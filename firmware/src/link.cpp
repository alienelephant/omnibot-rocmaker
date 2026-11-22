#include "link.h"

#include <Arduino.h>
#include <Preferences.h>
#include <WiFi.h>
#include <WiFiUdp.h>
#include <roclink.h>
#include <roclink_secure.h>

#include "config.h"
#include "link_policy.h"

#if ROCLINK_VERSION_MAJOR == 0 && ROCLINK_VERSION_MINOR < 4
#error "omnibot needs roclink 0.4 or later (session mode): update ../rocbotnet"
#endif

namespace botlink {

static Callbacks cb;
static Preferences store;  // NVS: the identity, the chain key and epoch, counters
static roclink_client_t node;
static roclink_sec_t sec;
static roclink_fcnt_t ctr;  // the chain counter: in session mode, JOIN_REQs only
static omni::LinkPolicy policy;
static WiFiUDP udp;
static bool udp_open = false;
static const IPAddress gateway_ip(GATEWAY_IP);
static uint8_t join_frame[ROCLINK_FRAME_MAX_LEN];  // the sealed JOIN_REQ, resent byte for byte
static int join_len = 0;
static Stats st;
static uint32_t last_refusal_log = 0;
static volatile uint8_t wifi_reason = 0;  // the last disconnect's reason, from the Wi-Fi event task
static uint32_t last_wifi_log = 0;
// Mirrors for other tasks (the LED task): loop() owns the real state.
static volatile bool wifi_flag = false;
static volatile bool session_flag = false;
static volatile bool halted_flag = false;

// What a Wi-Fi disconnect reason means for a bot that can't join.
static const char *wifi_hint(uint8_t r) {
    switch (r) {
        case 0: return "no attempt finished yet";
        case WIFI_REASON_NO_AP_FOUND: return "network not found: check WIFI_SSID, and that the Pi's AP is up";
        case WIFI_REASON_AUTH_FAIL:
        case WIFI_REASON_4WAY_HANDSHAKE_TIMEOUT:
        case WIFI_REASON_HANDSHAKE_TIMEOUT: return "refused: check WIFI_PASSWORD (vault_ap_passphrase)";
        case WIFI_REASON_ASSOC_FAIL:
        case WIFI_REASON_BEACON_TIMEOUT: return "weak or lost signal";
        default: return "see the ESP-IDF wifi_err_reason_t list";
    }
}

static void halt(const char *what) {
    // Never return into the main loop without persistence: the motors stay
    // unauthorized (no session), and the control task keeps them asleep.
    halted_flag = true;  // the LED task shows it (fast blink)
    session_flag = false;
    Serial.printf("[link] FATAL: %s\n", what);
    for (;;) delay(1000);
}

// The chain key and its epoch, one NVS entry: overwriting it erases the old
// key (roclink SECURITY.md R4).
static void store_key(const uint8_t key[16], uint32_t epoch) {
    uint8_t rec[20];
    memcpy(rec, &epoch, 4);
    memcpy(rec + 4, key, 16);
    if (store.putBytes("key", rec, sizeof(rec)) != sizeof(rec)) halt("cannot store the key");
    roclink_crypto_wipe(rec, sizeof(rec));
}

// Seals a plain frame, persisting first whatever a power cut must not lose.
static int seal(uint8_t *frame, int len, size_t cap) {
    for (;;) {
        int n = roclink_sec_seal(&sec, &ctr, NULL, NULL, frame, (size_t)len, frame, cap);
        if (n == ROCLINK_E_PERSIST) {
            uint32_t v = roclink_fcnt_to_persist(&ctr);
            if (store.putULong("fcnt", v) != sizeof(uint32_t)) halt("cannot store the counter");
            roclink_fcnt_persisted(&ctr, v);
        } else if (n == ROCLINK_E_PERSIST_KEY) {
            uint8_t key[16];
            uint32_t epoch = 0;
            roclink_sec_key_pending(&sec, key, &epoch);
            store_key(key, epoch);
            roclink_crypto_wipe(key, sizeof(key));
            roclink_sec_key_persisted(&sec, epoch);
            Serial.printf("[link] key ratchet: epoch %lu, old key erased\n", (unsigned long)epoch);
        } else {
            return n;
        }
    }
}

static bool transmit(const uint8_t *frame, int len) {
    if (!udp_open || len <= 0) return false;
    udp.beginPacket(gateway_ip, GATEWAY_PORT);
    udp.write(frame, (size_t)len);
    bool ok = udp.endPacket() == 1;
    if (ok) st.sent++;
    return ok;
}

// SECURITY.md R5 without a clock: ratchet once per session. "jep" holds 1 +
// the epoch of the last successful join. If this epoch already had one, move
// to the next before joining; a bot that never reaches the gateway doesn't
// advance, so it can't run past the gateway's ratchet limit.
static void ratchet_if_joined_this_epoch() {
    if (store.getULong("jep", 0) != sec.epoch + 1) return;
    if (roclink_fcnt_next_epoch(&ctr) != ROCLINK_OK) Serial.println("[link] last epoch: re-provision this bot");
}

static void new_join() {
    ratchet_if_joined_this_epoch();
    int n = roclink_client_build_join(&node, join_frame, sizeof(join_frame));
    if (n > 0) n = seal(join_frame, n, sizeof(join_frame));
    if (n < 0) {
        Serial.printf("[link] cannot build a JOIN_REQ: %s\n", roclink_status_str(n));
        join_len = 0;
        return;
    }
    join_len = n;
    st.joins++;
    Serial.printf("[link] joining %04X (chain fcnt %lu, epoch %lu)\n", GATEWAY_ADDR,
                  (unsigned long)(ctr.next - 1), (unsigned long)sec.epoch);
    transmit(join_frame, join_len);
}

static void send_status(bool ack) {
    uint8_t payload[16];
    int rssi = WiFi.RSSI();
    if (rssi < -128) rssi = -128;
    if (rssi > 0) rssi = 0;
    size_t plen = cb.build_status((int8_t)rssi, payload, sizeof(payload));
    if (plen == 0) return;
    uint8_t frame[ROCLINK_FRAME_MAX_LEN];
    int n = roclink_client_build_data(&node, omni::msg::kSchemaStatus, payload, plen,
                                      ack ? ROCLINK_SEND_ACK : ROCLINK_SEND_DEFAULT, frame, sizeof(frame));
    if (n > 0) n = seal(frame, n, sizeof(frame));
    if (n < 0) {
        Serial.printf("[link] cannot send STATUS: %s\n", roclink_status_str(n));
        return;
    }
    transmit(frame, n);

    // A self-test's result rides along with the next few STATUS frames.
    plen = cb.build_report(payload, sizeof(payload));
    if (plen == 0) return;
    n = roclink_client_build_data(&node, omni::msg::kSchemaTestReport, payload, plen, ROCLINK_SEND_DEFAULT, frame,
                                  sizeof(frame));
    if (n > 0) n = seal(frame, n, sizeof(frame));
    if (n > 0) transmit(frame, n);
}

static void handle(uint8_t *frame, size_t len, uint32_t now) {
    roclink_sec_info_t info;
    int n = roclink_sec_open(&sec, NULL, frame, len, &info);
    if (n < 0) {
        st.refused++;
        if (now - last_refusal_log >= 1000) {  // a stale binding refuses a few DRIVEs: don't flood the log
            last_refusal_log = now;
            Serial.printf("[link] refused a %u-byte frame: %s (%lu so far)\n", (unsigned)len,
                          roclink_status_str(n), (unsigned long)st.refused);
        }
        return;
    }
    if (info.session) policy.on_gateway_frame(now);  // authentic under this session: the gateway has it

    roclink_rx_t rx;
    roclink_client_handle(&node, frame, (size_t)n, &rx);
    switch (rx.kind) {
        case ROCLINK_RX_JOIN: {
            uint32_t lifetime = 0;
            uint16_t heartbeat = 0;
            roclink_join_ack_parse(rx.payload, rx.payload_len, &lifetime, &heartbeat);
            policy.on_joined(now, lifetime);
            store.putULong("jep", sec.epoch + 1);
            st.sessions++;
            Serial.printf("[link] session up with %04X: lifetime %lu s\n", rx.hdr.src, (unsigned long)lifetime);
            cb.on_session(true);
            break;
        }
        case ROCLINK_RX_DATA: {
            omni::msg::Command c = omni::msg::decode(rx.hdr.schema, rx.payload, rx.payload_len);
            if (c.kind == omni::msg::Kind::Invalid) {
                st.invalid++;
                Serial.printf("[link] not an allowed command: schema 0x%02X, %u bytes\n", rx.hdr.schema,
                              (unsigned)rx.payload_len);
            } else {
                st.commands++;
                cb.on_command(c);
            }
            break;
        }
        case ROCLINK_RX_ACK:
        case ROCLINK_RX_DUPLICATE:  // a STOP again: its ACK was lost; ACK it below, don't act twice
        case ROCLINK_RX_CONTROL:
            break;
        case ROCLINK_RX_DROP:
            return;
    }
    if (rx.ack_requested) {  // our ACK is a session frame like any other
        uint8_t ack[ROCLINK_FRAME_MAX_LEN];
        int an = roclink_client_build_ack(&node, &rx, ack, sizeof(ack));
        if (an > 0) an = seal(ack, an, sizeof(ack));
        if (an > 0) transmit(ack, an);
    }
}

bool begin(const Callbacks &callbacks) {
    cb = callbacks;
    static const uint8_t provisioned[16] = NODE_CHAIN_KEY;
    store.begin("roclink", false);

    // The stored key belongs to the node the board first booted as. Flashed as
    // another bot, it starts that bot's key and counter afresh: signing as the
    // new address with the old key would only be refused.
    const uint32_t id = (uint32_t)ROCLINK_NET << 16 | ROCLINK_NODE;
    uint8_t rec[20];
    uint32_t epoch = 0;
    bool have = store.getBytes("key", rec, sizeof(rec)) == sizeof(rec);
    if (have && store.getULong("id", 0) != id) {
        Serial.printf("[link] stored key is another node's: starting %02X/%04X afresh\n", ROCLINK_NET, ROCLINK_NODE);
        store.remove("fcnt");
        store.remove("jep");
        have = false;
    }
    if (have) {
        memcpy(&epoch, rec, 4);
    } else {
        store_key(provisioned, 0);
        memcpy(rec + 4, provisioned, 16);
        store.putULong("id", id);
    }

    roclink_sec_config_t sc;
    roclink_sec_config_default(&sc);  // enc, 8-byte tags, require enc
    sc.net_id = ROCLINK_NET;
    sc.addr = ROCLINK_NODE;
    sc.always_listening = true;  // DRIVE frames arrive at any time
    sc.session_mode = true;
    roclink_status_t rs = roclink_sec_init_node_at(&sec, &sc, rec + 4, 0, epoch);
    roclink_crypto_wipe(rec, sizeof(rec));
    if (rs != ROCLINK_OK) {
        Serial.printf("[link] security setup failed: %s\n", roclink_status_str(rs));
        halted_flag = true;
        return false;
    }
    roclink_fcnt_init(&ctr, store.getULong("fcnt", 0), 0);  // continue past the reservation

    roclink_client_config_t cc = {ROCLINK_NET, ROCLINK_NODE, GATEWAY_ADDR};
    roclink_client_init(&node, &cc, (uint8_t)esp_random());

    Serial.printf("[link] bot %02X/%04X, epoch %lu%s; Wi-Fi %s\n", ROCLINK_NET, ROCLINK_NODE,
                  (unsigned long)epoch,
#ifdef NODE_KEY_IS_DEMO
                  " (DEMO key)",
#else
                  "",
#endif
                  WIFI_SSID);
    WiFi.onEvent([](arduino_event_id_t, arduino_event_info_t info) { wifi_reason = info.wifi_sta_disconnected.reason; },
                 ARDUINO_EVENT_WIFI_STA_DISCONNECTED);
    WiFi.mode(WIFI_STA);
    WiFi.setAutoReconnect(true);
    WiFi.begin(WIFI_SSID, WIFI_PASSWORD);
    WiFi.setSleep(false);  // power save adds 100 ms or more of latency (ARCHITECTURE.md 5.3)
    return true;
}

void loop() {
    const uint32_t now = millis();
    const bool up = WiFi.status() == WL_CONNECTED;
    if (up && !udp_open) {
        udp_open = udp.begin(GATEWAY_PORT) == 1;
        Serial.printf("[link] Wi-Fi up: %s, RSSI %d\n", WiFi.localIP().toString().c_str(), WiFi.RSSI());
    } else if (!up && udp_open) {
        udp.stop();
        udp_open = false;
        Serial.println("[link] Wi-Fi down");
    }
    if (!up && now - last_wifi_log >= 5000) {  // never silent while off the network
        last_wifi_log = now;
        const uint8_t r = wifi_reason;
        Serial.printf("[link] no Wi-Fi yet: joining '%s' (last: reason %u, %s)\n", WIFI_SSID, r, wifi_hint(r));
    }
    policy.on_network(udp_open, now);

    // Everything that arrived, from the gateway's address only (a cheap filter;
    // the security is roclink's, whoever sent the bytes).
    while (udp_open && udp.parsePacket() > 0) {
        uint8_t frame[ROCLINK_FRAME_MAX_LEN];
        const bool from_gateway = udp.remoteIP() == gateway_ip;
        int n = udp.read(frame, sizeof(frame));
        if (n > 0 && from_gateway) handle(frame, (size_t)n, now);
    }

    policy.set_active(cb.is_active());
    switch (policy.poll(now)) {
        case omni::LinkAction::NewJoin: new_join(); break;
        case omni::LinkAction::ResendJoin: transmit(join_frame, join_len); break;
        case omni::LinkAction::Status: send_status(false); break;
        case omni::LinkAction::StatusAck: send_status(true); break;
        case omni::LinkAction::EndSession:
            roclink_sec_session_end(&sec);
            Serial.println("[link] session lost or expired: motors off, joining again");
            cb.on_session(false);
            break;
        case omni::LinkAction::None: break;
    }
    wifi_flag = udp_open;
    session_flag = policy.in_session();
}

bool in_session() { return session_flag; }
bool wifi_up() { return wifi_flag; }
bool halted() { return halted_flag; }
const Stats &stats() { return st; }

}  // namespace botlink
