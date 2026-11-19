// Staging build: the first firmware a new board gets, over USB. It
//   1. tests the motors: a pin self-test with the drivers asleep, then each
//      motor forward and reverse (3 s after boot, so a monitor can attach);
//   2. joins the bots' Wi-Fi as omnibot-staging-XXXXXX and waits for its real
//      firmware (bot1, bot2, ...), pushed over the air by tools/ota_push.py.
// It accepts only images signed with the key in include/ota_public_key.h
// (tools/ota_sign.py); anything else is refused and the board stays as it is.
// A bot build has no update endpoint: going back to staging is over USB.
//
// No console commands: the USB console only logs, and the LED shows the phase:
//   solid          testing the motors, or receiving an update
//   fast blink     the motor test failed (see the log or GET /); updates still work
//   medium blink   test done, joining Wi-Fi
//   slow blink     ready: on Wi-Fi, waiting for an update
//
// HTTP (port 80, reachable only from the bots' network, i.e. the Pi):
//   GET  /                      status and test results, as text
//   POST /update?size=N         multipart upload of a signed image of N bytes
#include <Arduino.h>
#include <Update.h>
#include <WebServer.h>
#include <WiFi.h>
#include <esp_mac.h>
#include <SHA2Builder.h>
#include <mbedtls/pk.h>

#include "board_pins.h"
#include "hal_motors.h"
#include "ota_public_key.h"

#if __has_include("secrets.h")
#include "secrets.h"
#endif
#if !defined(WIFI_SSID) || !defined(WIFI_PASSWORD)
#error "staging needs WIFI_SSID and WIFI_PASSWORD in include/secrets.h (copy secrets.h.example)"
#endif

// ------------------------------------------------------------ signature check
//
// A signed image is the firmware, then a 512-byte block: the DER ECDSA P-256
// signature over the firmware's SHA-256, zero-padded (tools/ota_sign.py). The
// firmware streams into the spare app partition while it's hashed here; the
// signature is checked before Update.end(), which is what switches the boot
// partition, so an image that fails is never booted.
//
// Not the core's Update.installSignature(): in arduino-esp32 3.3.7,
// Update.begin() resets the signature size that installSignature() set, so the
// core then never checks the signature and accepts any image. And the hash is
// the core's software SHA-256, not mbedtls's: a hardware SHA context held open
// for the whole upload stalled the Wi-Fi stack, which shares that engine.

static constexpr size_t kSigBlock = 512;

class Verifier {
public:
    Verifier() {
        mbedtls_pk_init(&pk_);
        ok_ = mbedtls_pk_parse_public_key(&pk_, OTA_PUBLIC_KEY, OTA_PUBLIC_KEY_LEN) == 0 &&
              mbedtls_pk_can_do(&pk_, MBEDTLS_PK_ECKEY);
    }
    bool ok() const { return ok_; }
    // `block`: the 512-byte signature block; `digest`: SHA-256 of the firmware.
    bool check(const uint8_t *block, const uint8_t digest[32]) {
        if (!ok_ || block[0] != 0x30 || block[1] >= 0x80) return false;  // DER SEQUENCE, short length
        return mbedtls_pk_verify(&pk_, MBEDTLS_MD_SHA256, digest, 32, block, (size_t)block[1] + 2) == 0;
    }

private:
    mbedtls_pk_context pk_;
    bool ok_ = false;
};

static Verifier verifier;

// ------------------------------------------------------------------- state

enum class Phase : uint8_t { Waiting, PinTest, Spinning, Done, Updating };
static Phase phase = Phase::Waiting;

static constexpr uint32_t kStartDelayMs = 3000;
static constexpr uint32_t kStepMs = 1000, kPauseMs = 500;
static constexpr float kTestDuty = 0.4f;
struct Step {
    int motor;
    int dir;
};
static constexpr Step kSteps[] = {{0, 1}, {0, -1}, {1, 1}, {1, -1}, {2, 1}, {2, -1}};
static constexpr int kStepCount = sizeof(kSteps) / sizeof(kSteps[0]);
static const char *const kWheel[omni::kMotors] = {"front right", "front left", "back"};

static int step = 0;           // the step running, or next
static bool step_on = false;   // a motor is running (else: pausing before the next step)
static uint32_t step_at = 0;   // when the current step or pause ends
static bool test_failed = false;
static String test_report;     // for GET /

static char host[32];
static WebServer server(80);
static bool server_started = false;
static bool wifi_was_up = false;
static uint32_t last_wifi_log = 0, last_heartbeat = 0;
static size_t update_size = 0;
static String update_error;
static volatile uint8_t wifi_reason = 0;  // the last disconnect's reason, from the Wi-Fi event task

static const char *wifi_hint(uint8_t r) {
    switch (r) {
        case 0: return "no attempt finished yet";
        case WIFI_REASON_NO_AP_FOUND: return "network not found: check WIFI_SSID, and that the Pi's AP is up";
        case WIFI_REASON_AUTH_FAIL:
        case WIFI_REASON_4WAY_HANDSHAKE_TIMEOUT:
        case WIFI_REASON_HANDSHAKE_TIMEOUT: return "refused: check WIFI_PASSWORD (vault_ap_passphrase)";
        case WIFI_REASON_AUTH_EXPIRE:
        case WIFI_REASON_ASSOC_FAIL:
        case WIFI_REASON_BEACON_TIMEOUT: return "weak or lost signal: is the antenna on?";
        default: return "see the ESP-IDF wifi_err_reason_t list";
    }
}

// ------------------------------------------------------------------ helpers

static const char *xiao_pin(uint8_t gpio) {
    switch (gpio) {
        case 1: return "D0";
        case 2: return "D1";
        case 3: return "D2";
        case 4: return "D3";
        case 5: return "D4";
        case 6: return "D5";
        case 43: return "D6";
        case 44: return "D7";
        case 7: return "D8";
        case 8: return "D9";
        case 9: return "D10";
        default: return "?";
    }
}

// Logs a line to the console and keeps it for GET /.
static void report(const char *fmt, ...) {
    char buf[160];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    Serial.printf("[staging] %s\n", buf);
    test_report += buf;
    test_report += '\n';
}

static void motor(int m, float duty) {
    omni::Outputs out{{0, 0, 0}, duty != 0.0f};
    if (m >= 0) out.duty[m] = duty;
    hal::motors_apply(out);
}

static void fail_test(const char *why) {
    hal::motors_off();
    test_failed = true;
    phase = Phase::Done;
    report("motor test: FAILED: %s", why);
}

// --------------------------------------------------------------- motor test

static void print_boot() {
    Serial.printf("[staging] boot: omnibot staging build, %s, %s\n", host, verifier.ok() ? "update key loaded"
                                                                                       : "UPDATE KEY BAD: updates refused");
    for (int i = 0; i < omni::kMotors; i++)
        Serial.printf("[staging] pin: motor %d (%s) IN1 %s, IN2 %s\n", i, kWheel[i], xiao_pin(pins::kIn1[i]),
                      xiao_pin(pins::kIn2[i]));
    Serial.printf("[staging] pin: SLEEP %s, FAULT %s\n", xiao_pin(pins::kSleep), xiao_pin(pins::kFault));
}

static void pin_test() {
    hal::PinCheck pc;
    hal::motors_pin_check(&pc);
    bool ok = true;
    for (int i = 0; i < omni::kMotors * 2; i++) {
        const char *pin = xiao_pin(hal::motor_pin(i));
        if (pc.stuck_high[i]) {
            report("pin test: FAIL motor %d IN%d %s reads high undriven: tied to 3.3 V?", i / 2, i % 2 + 1, pin);
            ok = false;
        } else if (pc.stuck_low[i]) {
            report("pin test: FAIL motor %d IN%d %s can't go high: shorted to GND?", i / 2, i % 2 + 1, pin);
            ok = false;
        } else if (pc.bridged_to[i] >= 0) {
            const int j = pc.bridged_to[i];
            report("pin test: FAIL motor %d IN%d %s bridged to motor %d IN%d %s", i / 2, i % 2 + 1, pin, j / 2,
                   j % 2 + 1, xiao_pin(hal::motor_pin(j)));
            ok = false;
        }
    }
    if (hal::motors_fault()) {
        report("pin test: FAIL FAULT (%s) reads low with the drivers asleep: check its wiring", xiao_pin(pins::kFault));
        ok = false;
    }
    if (!ok) return fail_test("pin test (no motor was run: spinning could damage the XIAO)");
    report("pin test: passed: every motor pin drives high, no shorts (an open wire doesn't show)");
    phase = Phase::Spinning;
    step = 0;
    step_on = false;
    step_at = millis() + kPauseMs;
}

static void run_test(uint32_t now) {
    switch (phase) {
        case Phase::Waiting:
            if ((int32_t)(now - kStartDelayMs) < 0) return;
            print_boot();  // again: the copy printed in setup() is gone before a monitor opens
            Serial.println("[staging] motor test: start (the wheels will turn)");
            test_report = "";
            phase = Phase::PinTest;
            pin_test();
            return;
        case Phase::Spinning:
            if (step_on && hal::motors_fault()) {
                return fail_test("FAULT went low: a driver reports overcurrent, overheating or undervoltage");
            }
            if ((int32_t)(now - step_at) < 0) return;
            if (step_on) {  // a step's time is up
                motor(-1, 0);
                step_on = false;
                step++;
                step_at = now + kPauseMs;
                if (step >= kStepCount) {
                    phase = Phase::Done;
                    report("motor test: done: did each wheel turn both ways? If not: that motor's IN or OUT wires,");
                    report("motor test:   or its module's GND (shared with the XIAO), VCC, or SLEEP from %s.",
                           xiao_pin(pins::kSleep));
                    report("motor test: forward should turn the bot counter-clockwise (from above); a motor that");
                    report("motor test:   turned it clockwise needs invert[] = true in include/bot_config.h.");
                }
                return;
            }
            {
                const Step &s = kSteps[step];
                report("motor test: step %d of %d: motor %d (%s wheel) %s, IN%d %s high: WATCH it", step + 1,
                       kStepCount, s.motor, kWheel[s.motor], s.dir > 0 ? "forward" : "reverse", s.dir > 0 ? 1 : 2,
                       xiao_pin(s.dir > 0 ? pins::kIn1[s.motor] : pins::kIn2[s.motor]));
                motor(s.motor, s.dir * kTestDuty);
                step_on = true;
                step_at = now + kStepMs;
            }
            return;
        default:
            return;
    }
}

// ------------------------------------------------------------------- update

static void handle_status() {
    String s = "omnibot-staging\n";
    s += String("host: ") + host + "\n";
    s += String("mac: ") + WiFi.macAddress() + "\n";
    s += String("update key: ") + (verifier.ok() ? "loaded" : "BAD (updates refused)") + "\n";
    s += "motor test: ";
    s += phase == Phase::Done ? (test_failed ? "FAILED" : "done") : phase == Phase::Updating ? "stopped (update)" : "running";
    s += "\n\n" + test_report;
    server.send(200, "text/plain", s);
}

static SHA256Builder fw_hash;
static size_t received = 0;            // bytes of the signed image so far
static size_t next_progress = 0;
static uint8_t sig_block[kSigBlock];   // its last 512 bytes
static bool update_ok = false;

static void handle_upload() {
    HTTPUpload &up = server.upload();
    switch (up.status) {
        case UPLOAD_FILE_START: {
            update_error = "";
            update_ok = false;
            received = 0;
            update_size = (size_t)server.arg("size").toInt();
            hal::motors_off();  // whatever the test was doing
            phase = Phase::Updating;
            Serial.printf("[staging] update: receiving %u bytes from %s\n", (unsigned)update_size,
                          server.client().remoteIP().toString().c_str());
            fw_hash.begin();
            next_progress = 128 * 1024;
            if (!verifier.ok()) {
                update_error = "the staging build's update key is bad";
            } else if (update_size <= kSigBlock) {
                update_error = "missing or too small ?size= (the signed image's size in bytes)";
            } else if (!Update.begin(update_size - kSigBlock)) {  // the firmware only, not the signature block
                update_error = String("cannot start: ") + Update.errorString();
            }
            break;
        }
        case UPLOAD_FILE_WRITE: {
            if (update_error.length()) break;
            if (received + up.currentSize > update_size) {
                update_error = "more data than ?size= said";
                break;
            }
            const size_t fw_size = update_size - kSigBlock;
            const uint8_t *p = up.buf;
            size_t n = up.currentSize;
            if (received < fw_size) {  // firmware bytes: hash and write
                const size_t fw = min(n, fw_size - received);
                fw_hash.add(p, fw);
                if (Update.write((uint8_t *)p, fw) != fw) {
                    update_error = String("write failed: ") + Update.errorString();
                    break;
                }
                received += fw;
                p += fw;
                n -= fw;
            }
            memcpy(sig_block + (received - fw_size), p, n);  // the rest is the signature block
            received += n;
            if (received >= next_progress) {
                next_progress += 128 * 1024;
                Serial.printf("[staging] update: %u of %u bytes\n", (unsigned)received, (unsigned)update_size);
            }
            break;
        }
        case UPLOAD_FILE_END: {
            uint8_t digest[32];
            fw_hash.calculate();
            fw_hash.getBytes(digest);
            if (update_error.length()) break;
            if (received != update_size) {
                update_error = "image shorter than ?size= said";
            } else if (!verifier.check(sig_block, digest)) {
                update_error = "BAD SIGNATURE: not signed with this build's update key";
            } else if (!Update.end()) {  // only now: switches the boot partition
                update_error = String("refused: ") + Update.errorString();
            } else {
                update_ok = true;
            }
            break;
        }
        case UPLOAD_FILE_ABORTED:
            update_error = "upload aborted";
            break;
    }
}

static void handle_update_done() {
    if (!update_ok) {
        if (Update.isRunning()) Update.abort();  // the boot partition stays as it is
        if (!update_error.length()) update_error = "no image received";
        Serial.printf("[staging] update: FAILED: %s; still staging\n", update_error.c_str());
        server.send(400, "text/plain", "FAILED: " + update_error + "\n");
        phase = Phase::Done;
        return;
    }
    Serial.println("[staging] update: signature verified, image written: rebooting into it");
    server.send(200, "text/plain", "OK: signature verified, rebooting into the new firmware\n");
    delay(500);  // let the reply go out
    ESP.restart();
}

// --------------------------------------------------------------------- wifi

static void wifi_loop(uint32_t now) {
    const bool up = WiFi.status() == WL_CONNECTED;
    if (up && !wifi_was_up) {
        Serial.printf("[staging] Wi-Fi: on '%s' as %s, %s: ready for an update\n", WIFI_SSID, host,
                      WiFi.localIP().toString().c_str());
        if (!server_started) {
            server.on("/", HTTP_GET, handle_status);
            server.on("/update", HTTP_POST, handle_update_done, handle_upload);
            server.begin();
            server_started = true;
        }
    } else if (!up && wifi_was_up) {
        Serial.println("[staging] Wi-Fi: lost, rejoining");
    }
    wifi_was_up = up;
    if (!up && now - last_wifi_log >= 5000) {
        last_wifi_log = now;
        const uint8_t r = wifi_reason;
        Serial.printf("[staging] Wi-Fi: joining '%s' (last: reason %u, %s)\n", WIFI_SSID, r, wifi_hint(r));
    }
    // Still off the network well after the test: look for it once, and say how
    // strong it is (blocks ~2 s, which is fine with the motors done).
    static bool scanned = false;
    if (!up && !scanned && phase == Phase::Done && now > 20000) {
        scanned = true;
        WiFi.disconnect();  // a station that's busy joining can't scan
        const int n = WiFi.scanNetworks();
        int best = -1;
        for (int i = 0; i < n; i++)
            if (WiFi.SSID(i) == WIFI_SSID && (best < 0 || WiFi.RSSI(i) > WiFi.RSSI(best))) best = i;
        if (n < 0)
            Serial.printf("[staging] Wi-Fi: scan failed (%d)\n", n);
        else if (best < 0)
            Serial.printf("[staging] Wi-Fi: scan: '%s' not seen (%d other networks): AP down, out of range, or no antenna\n",
                          WIFI_SSID, n);
        else
            Serial.printf("[staging] Wi-Fi: scan: '%s' at %d dBm on channel %d%s\n", WIFI_SSID, (int)WiFi.RSSI(best),
                          (int)WiFi.channel(best), WiFi.RSSI(best) < -80 ? ": too weak, check the antenna" : "");
        WiFi.scanDelete();
        WiFi.begin(WIFI_SSID, WIFI_PASSWORD);
    }
    if (server_started) server.handleClient();
}

// --------------------------------------------------------------------- main

static void led(uint32_t now) {
    bool lit;
    if (phase == Phase::PinTest || phase == Phase::Spinning || phase == Phase::Updating) lit = true;
    else if (test_failed) lit = (now / 100) % 2 == 0;
    else if (phase == Phase::Waiting) lit = false;
    else if (!wifi_was_up) lit = (now / 250) % 2 == 0;
    else lit = (now / 1000) % 2 == 0;
    digitalWrite(pins::kLed, lit ? LOW : HIGH);  // active low
}

void setup() {
    hal::motors_begin();  // first: drivers asleep, inputs low
    pinMode(pins::kLed, OUTPUT);
    digitalWrite(pins::kLed, HIGH);
    // USB serial: what's printed before a monitor opens is lost (the boot report
    // is printed again when the test starts), and a write never blocks.
    Serial.setTxTimeoutMs(0);
    Serial.begin(115200);

    uint8_t mac[6];
    esp_read_mac(mac, ESP_MAC_WIFI_STA);  // Wi-Fi isn't started yet
    snprintf(host, sizeof host, "omnibot-staging-%02x%02x%02x", mac[3], mac[4], mac[5]);
    print_boot();

    WiFi.onEvent([](arduino_event_id_t, arduino_event_info_t info) { wifi_reason = info.wifi_sta_disconnected.reason; },
                 ARDUINO_EVENT_WIFI_STA_DISCONNECTED);
    WiFi.setHostname(host);  // before mode(): the Pi's DHCP leases show it
    WiFi.mode(WIFI_STA);
    WiFi.setAutoReconnect(true);
    WiFi.begin(WIFI_SSID, WIFI_PASSWORD);
    WiFi.setSleep(false);
    last_heartbeat = millis();
}

void loop() {
    const uint32_t now = millis();
    while (Serial.available()) Serial.read();  // no commands
    run_test(now);
    wifi_loop(now);
    led(now);
    if (phase == Phase::Done && wifi_was_up && now - last_heartbeat >= 10000) {
        last_heartbeat = now;
        Serial.printf("[staging] ready: %s at %s, motor test %s; push with tools/ota_push.py\n", host,
                      WiFi.localIP().toString().c_str(), test_failed ? "FAILED" : "done");
    }
    delay(1);
}
