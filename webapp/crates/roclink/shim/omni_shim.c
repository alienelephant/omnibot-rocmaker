/* omni_shim.c - see omni_shim.h. */
#include "omni_shim.h"

#include <stdlib.h>
#include <string.h>

#include "roclink.h"
#include "roclink_secure.h"

#if ROCLINK_VERSION_MAJOR == 0 && ROCLINK_VERSION_MINOR < 4
#error "omnibot needs roclink 0.4 or later (session mode): update ../rocbotnet"
#endif

typedef struct {
    uint16_t node;
    roclink_sec_peer_t peer;        /* persisted (as a record) */
    roclink_sec_session_t session;  /* RAM only */
} bot_t;

struct omni_gw {
    roclink_sec_t sec;
    roclink_fcnt_t ctr;
    uint32_t stored_fcnt; /* the reservation value the saved state holds */
    roclink_server_t srv;
    roclink_peer_t srv_peers[OMNI_MAX_BOTS];
    bot_t bots[OMNI_MAX_BOTS];
    size_t bot_count;
    uint32_t lifetime_s;
    uint16_t heartbeat_s;
    omni_save_fn save;
    void *ctx;
};

#define STATE_MAGIC "OMG1"
#define STATE_HEAD (4u + 4u + 1u)
#define STATE_ROW (2u + ROCLINK_SEC_PEER_RECORD_LEN)

static void put_le32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)v;
    p[1] = (uint8_t)(v >> 8);
    p[2] = (uint8_t)(v >> 16);
    p[3] = (uint8_t)(v >> 24);
}
static uint32_t get_le32(const uint8_t *p) {
    return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

static bot_t *find_bot(omni_gw *gw, uint16_t node) {
    size_t i;
    for (i = 0; i < gw->bot_count; ++i) {
        if (gw->bots[i].node == node) return &gw->bots[i];
    }
    return NULL;
}

omni_gw *omni_gw_new(uint8_t net_id, uint16_t addr, uint32_t lifetime_s, uint16_t heartbeat_s,
                     omni_save_fn save, void *ctx) {
    roclink_sec_config_t sc;
    roclink_server_config_t vc;
    omni_gw *gw;
    if (!save || lifetime_s < ROCLINK_JOIN_LIFETIME_MIN || heartbeat_s == 0) return NULL;
    gw = (omni_gw *)calloc(1, sizeof(*gw));
    if (!gw) return NULL;
    roclink_sec_config_default(&sc); /* enc, 8-byte tags, require enc */
    sc.net_id = net_id;
    sc.addr = addr;
    sc.admission = ROCLINK_ADMIT_LISTED;
    /* Enrolled mode: no master here, only each bot's current chain key (SECURITY.md R3). */
    if (roclink_sec_init_gateway(&gw->sec, &sc, NULL, 0) != ROCLINK_OK) {
        free(gw);
        return NULL;
    }
    roclink_server_config_default(&vc);
    vc.net_id = net_id;
    vc.gateway_id = addr;
    vc.answer_any = false; /* bots join this gateway by address */
    if (roclink_server_init(&gw->srv, &vc, gw->srv_peers, OMNI_MAX_BOTS, 1) != ROCLINK_OK) {
        free(gw);
        return NULL;
    }
    roclink_fcnt_init(&gw->ctr, 0, 0);
    gw->lifetime_s = lifetime_s;
    gw->heartbeat_s = heartbeat_s;
    gw->save = save;
    gw->ctx = ctx;
    return gw;
}

void omni_gw_free(omni_gw *gw) {
    if (!gw) return;
    roclink_sec_wipe(&gw->sec);
    roclink_crypto_wipe(gw, sizeof(*gw));
    free(gw);
}

size_t omni_gw_state_len(const omni_gw *gw) {
    return gw ? STATE_HEAD + gw->bot_count * STATE_ROW : 0;
}

int omni_gw_export(const omni_gw *gw, uint8_t *out, size_t cap) {
    size_t i, n = omni_gw_state_len(gw);
    uint8_t *p;
    if (!gw || !out || cap < n) return ROCLINK_E_NOSPACE;
    memcpy(out, STATE_MAGIC, 4);
    put_le32(out + 4, gw->stored_fcnt);
    out[8] = (uint8_t)gw->bot_count;
    p = out + STATE_HEAD;
    for (i = 0; i < gw->bot_count; ++i, p += STATE_ROW) {
        p[0] = (uint8_t)gw->bots[i].node;
        p[1] = (uint8_t)(gw->bots[i].node >> 8);
        roclink_sec_peer_save(&gw->bots[i].peer, p + 2);
    }
    return (int)n;
}

int omni_gw_import(omni_gw *gw, const uint8_t *in, size_t len) {
    size_t i, count;
    const uint8_t *p;
    if (!gw || !in || len < STATE_HEAD || memcmp(in, STATE_MAGIC, 4) != 0) return ROCLINK_E_ARG;
    count = in[8];
    if (count > OMNI_MAX_BOTS || len != STATE_HEAD + count * STATE_ROW) return ROCLINK_E_ARG;
    gw->stored_fcnt = get_le32(in + 4);
    roclink_fcnt_init(&gw->ctr, gw->stored_fcnt, 0);
    gw->bot_count = 0;
    p = in + STATE_HEAD;
    for (i = 0; i < count; ++i, p += STATE_ROW) {
        bot_t *b = &gw->bots[gw->bot_count];
        memset(b, 0, sizeof(*b));
        b->node = (uint16_t)(p[0] | p[1] << 8);
        if (!roclink_is_node_addr(b->node) || roclink_sec_peer_load(&b->peer, p + 2) != ROCLINK_OK) {
            return ROCLINK_E_ARG;
        }
        gw->bot_count++;
    }
    return ROCLINK_OK;
}

int omni_gw_enroll(omni_gw *gw, uint16_t node, const uint8_t key[16], uint32_t epoch) {
    bot_t *b;
    roclink_status_t st;
    if (!gw || !key || !roclink_is_node_addr(node)) return ROCLINK_E_ARG;
    if (find_bot(gw, node)) return 0;
    if (gw->bot_count >= OMNI_MAX_BOTS) return ROCLINK_E_PEERS_FULL;
    b = &gw->bots[gw->bot_count];
    memset(b, 0, sizeof(*b));
    b->node = node;
    st = roclink_sec_peer_enroll(&b->peer, key, 0, epoch);
    if (st != ROCLINK_OK) return st;
    gw->bot_count++;
    return 1;
}

/* Persist the counter reservation through the application, then let roclink go on. */
static int persist_fcnt(omni_gw *gw) {
    uint32_t v = roclink_fcnt_to_persist(&gw->ctr);
    uint32_t before = gw->stored_fcnt;
    gw->stored_fcnt = v;
    if (gw->save(gw->ctx) != 0) {
        gw->stored_fcnt = before;
        return ROCLINK_E_PERSIST;
    }
    roclink_fcnt_persisted(&gw->ctr, v);
    return ROCLINK_OK;
}

int omni_gw_start(omni_gw *gw, uint32_t seed) {
    roclink_status_t st;
    if (!gw) return ROCLINK_E_ARG;
    gw->srv.rng = seed ? seed : 0x9E3779B9u;
    st = roclink_fcnt_skip(&gw->ctr, ROCLINK_FCNT_RESTART_SKIP);
    if (st != ROCLINK_OK) return st;
    return persist_fcnt(gw); /* store the new position now, not at the first JOIN_ACK */
}

static int seal(omni_gw *gw, const roclink_sec_info_t *opener, bot_t *b, uint8_t *frame, int len,
                size_t cap) {
    for (;;) {
        int n = roclink_sec_seal_ex(&gw->sec, &gw->ctr, opener, &b->peer, &b->session, frame,
                                    (size_t)len, frame, cap);
        if (n != ROCLINK_E_PERSIST) return n;
        n = persist_fcnt(gw);
        if (n != ROCLINK_OK) return n;
    }
}

static void drop_rx(omni_rx *rx, int status) {
    rx->kind = OMNI_RX_DROP;
    rx->status = status;
}

void omni_gw_receive(omni_gw *gw, uint8_t *frame, size_t len, uint32_t now_ms, omni_rx *rx) {
    roclink_header_t h;
    const uint8_t *payload;
    size_t plen;
    roclink_sec_info_t info;
    roclink_rx_t r;
    bot_t *b;
    int n;
    if (!rx) return;
    memset(rx, 0, sizeof(*rx));
    if (!gw || !frame) {
        drop_rx(rx, ROCLINK_E_ARG);
        return;
    }
    /* Which bot? Only enrolled ones exist here (listed admission). */
    n = roclink_decode(frame, len, &h, &payload, &plen);
    if (n != ROCLINK_OK) {
        drop_rx(rx, n);
        return;
    }
    rx->node = h.src;
    b = find_bot(gw, h.src);
    if (!b) {
        drop_rx(rx, ROCLINK_E_NOT_ENROLLED);
        return;
    }
    n = roclink_sec_open_ex(&gw->sec, &b->peer, &b->session, frame, len, &info);
    if (n < 0) {
        drop_rx(rx, n);
        return;
    }
    rx->authentic = 1;
    roclink_server_handle_opened(&gw->srv, frame, (size_t)n, now_ms, &info, &r);
    rx->schema = r.hdr.schema;
    rx->seq = r.hdr.seq;

    switch (r.kind) {
        case ROCLINK_RX_JOIN: {
            const int repeat = info.retransmission;
            rx->kind = OMNI_RX_JOIN;
            if (!repeat && gw->save(gw->ctx) != 0) { /* the peer record moved: store it first */
                drop_rx(rx, ROCLINK_E_PERSIST);
                return;
            }
            n = roclink_server_build_join_ack(&gw->srv, &r, gw->lifetime_s, gw->heartbeat_s, rx->reply,
                                              sizeof(rx->reply));
            if (n > 0) n = seal(gw, &info, b, rx->reply, n, sizeof(rx->reply));
            if (n < 0) {
                drop_rx(rx, n); /* e.g. no_session: a repeat after the session was used */
                return;
            }
            rx->reply_len = (uint16_t)n;
            rx->session_started = !repeat;
            return;
        }
        case ROCLINK_RX_DATA:
        case ROCLINK_RX_DUPLICATE:
        case ROCLINK_RX_CONTROL:
            rx->kind = r.kind == ROCLINK_RX_DATA ? OMNI_RX_DATA
                       : r.kind == ROCLINK_RX_DUPLICATE ? OMNI_RX_DUPLICATE
                                                        : OMNI_RX_CONTROL;
            if (r.payload_len > OMNI_PAYLOAD_MAX) {
                drop_rx(rx, ROCLINK_E_TOO_LONG);
                return;
            }
            rx->payload_len = (uint8_t)r.payload_len;
            memcpy(rx->payload, r.payload, r.payload_len);
            break;
        case ROCLINK_RX_ACK:
            rx->kind = OMNI_RX_ACK;
            return;
        case ROCLINK_RX_DROP:
        default:
            drop_rx(rx, r.status);
            return;
    }
    if (r.ack_requested) {
        n = roclink_server_build_ack(&gw->srv, &r, 0, rx->reply, sizeof(rx->reply));
        if (n > 0) n = seal(gw, &info, b, rx->reply, n, sizeof(rx->reply));
        if (n > 0) rx->reply_len = (uint16_t)n;
    }
}

int omni_gw_downlink(omni_gw *gw, uint16_t node, uint8_t schema, const uint8_t *data, size_t len,
                     int ack_req, uint8_t seq, uint8_t *out, size_t cap) {
    roclink_sec_info_t opener;
    bot_t *b;
    int n;
    if (!gw || !out) return ROCLINK_E_ARG;
    b = find_bot(gw, node);
    if (!b) return ROCLINK_E_NOT_ENROLLED;
    if (!roclink_sec_session_binding(&b->session, &opener)) return ROCLINK_E_NO_SESSION;
    n = roclink_server_build_data_seq(&gw->srv, node, schema, data, len,
                                      ack_req ? ROCLINK_FLAG_ACK_REQ : 0, seq, out, cap);
    if (n < 0) return n;
    return seal(gw, &opener, b, out, n, cap);
}

int omni_gw_session_active(const omni_gw *gw, uint16_t node) {
    size_t i;
    if (!gw) return 0;
    for (i = 0; i < gw->bot_count; ++i) {
        if (gw->bots[i].node == node) return roclink_sec_session_is_active(&gw->bots[i].session);
    }
    return 0;
}

void omni_gw_session_end(omni_gw *gw, uint16_t node) {
    bot_t *b = gw ? find_bot(gw, node) : NULL;
    if (b) roclink_sec_session_clear(&b->session);
}

/* ------------------------------------------------------------------- node */

struct omni_node {
    roclink_sec_t sec;
    roclink_fcnt_t ctr;
    roclink_client_t cli;
};

omni_node *omni_node_new(uint8_t net_id, uint16_t node, uint16_t gateway, const uint8_t key[16],
                         uint32_t epoch, uint32_t fcnt, uint8_t first_seq) {
    roclink_sec_config_t sc;
    roclink_client_config_t cc;
    omni_node *n;
    if (!key) return NULL;
    n = (omni_node *)calloc(1, sizeof(*n));
    if (!n) return NULL;
    roclink_sec_config_default(&sc);
    sc.net_id = net_id;
    sc.addr = node;
    sc.always_listening = true;
    sc.session_mode = true;
    cc.net_id = net_id;
    cc.node_id = node;
    cc.gateway_id = gateway;
    if (roclink_sec_init_node_at(&n->sec, &sc, key, 0, epoch) != ROCLINK_OK ||
        roclink_client_init(&n->cli, &cc, first_seq) != ROCLINK_OK) {
        omni_node_free(n);
        return NULL;
    }
    /* No persistence in a simulated node: node_seal() marks each reservation stored. */
    roclink_fcnt_init(&n->ctr, fcnt, 0);
    return n;
}

void omni_node_free(omni_node *n) {
    if (!n) return;
    roclink_sec_wipe(&n->sec);
    roclink_crypto_wipe(n, sizeof(*n));
    free(n);
}

static int node_seal(omni_node *n, uint8_t *out, int len, size_t cap) {
    for (;;) {
        int r = roclink_sec_seal(&n->sec, &n->ctr, NULL, NULL, out, (size_t)len, out, cap);
        if (r == ROCLINK_E_PERSIST) {
            roclink_fcnt_persisted(&n->ctr, roclink_fcnt_to_persist(&n->ctr));
        } else if (r == ROCLINK_E_PERSIST_KEY) {
            uint32_t e = 0;
            roclink_sec_key_pending(&n->sec, NULL, &e);
            roclink_sec_key_persisted(&n->sec, e);
        } else {
            return r;
        }
    }
}

int omni_node_join(omni_node *n, uint8_t *out, size_t cap) {
    int len;
    if (!n || !out) return ROCLINK_E_ARG;
    len = roclink_client_build_join(&n->cli, out, cap);
    return len < 0 ? len : node_seal(n, out, len, cap);
}

int omni_node_data(omni_node *n, uint8_t schema, const uint8_t *data, size_t len, int ack_req,
                   uint8_t *out, size_t cap) {
    int l;
    if (!n || !out) return ROCLINK_E_ARG;
    l = roclink_client_build_data(&n->cli, schema, data, len,
                                  ack_req ? ROCLINK_SEND_ACK : ROCLINK_SEND_DEFAULT, out, cap);
    return l < 0 ? l : node_seal(n, out, l, cap);
}

void omni_node_receive(omni_node *n, uint8_t *frame, size_t len, omni_rx *rx) {
    roclink_sec_info_t info;
    roclink_rx_t r;
    int m;
    if (!rx) return;
    memset(rx, 0, sizeof(*rx));
    if (!n || !frame) {
        drop_rx(rx, ROCLINK_E_ARG);
        return;
    }
    rx->node = n->sec.cfg.addr;
    m = roclink_sec_open(&n->sec, NULL, frame, len, &info);
    if (m < 0) {
        drop_rx(rx, m);
        return;
    }
    rx->authentic = 1;
    roclink_client_handle(&n->cli, frame, (size_t)m, &r);
    rx->schema = r.hdr.schema;
    rx->seq = r.hdr.seq;
    switch (r.kind) {
        case ROCLINK_RX_JOIN:
            rx->kind = OMNI_RX_JOIN;
            rx->session_started = 1;
            roclink_join_ack_parse(r.payload, r.payload_len, &rx->lifetime_s, NULL);
            return;
        case ROCLINK_RX_ACK: rx->kind = OMNI_RX_ACK; return;
        case ROCLINK_RX_DATA: rx->kind = OMNI_RX_DATA; break;
        case ROCLINK_RX_DUPLICATE: rx->kind = OMNI_RX_DUPLICATE; break;
        case ROCLINK_RX_CONTROL: rx->kind = OMNI_RX_CONTROL; break;
        case ROCLINK_RX_DROP:
        default: drop_rx(rx, r.status); return;
    }
    if (r.payload_len <= OMNI_PAYLOAD_MAX) {
        rx->payload_len = (uint8_t)r.payload_len;
        memcpy(rx->payload, r.payload, r.payload_len);
    }
    if (r.ack_requested) {
        m = roclink_client_build_ack(&n->cli, &r, rx->reply, sizeof(rx->reply));
        if (m > 0) m = node_seal(n, rx->reply, m, sizeof(rx->reply));
        if (m > 0) rx->reply_len = (uint16_t)m;
    }
}

int omni_node_session_active(const omni_node *n) { return n && roclink_sec_session_active(&n->sec); }

uint32_t omni_node_fcnt(const omni_node *n) { return n ? n->ctr.next : 0; }

const char *omni_status_str(int status) { return roclink_status_str(status); }

size_t omni_rx_size(void) { return sizeof(omni_rx); }
