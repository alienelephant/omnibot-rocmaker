/*
 * omni_shim.h - a narrow C interface to roclink for Rust (crates/roclink).
 *
 * roclink's own structs are large and compiler-laid-out; mirroring them in
 * Rust would be fragile. Instead this shim owns all roclink state behind
 * opaque handles, and every call takes only integers and byte buffers, plus
 * one plain output struct with fixed-width fields (omni_rx). That struct is
 * the only layout Rust mirrors.
 *
 * Gateway: the omnibot-cmd side. Node: a simulated bot, for tests and the
 * fake-bot tool. Both are session mode (roclink PROTOCOL.md 10.8).
 */
#ifndef OMNI_SHIM_H
#define OMNI_SHIM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define OMNI_MAX_BOTS 16u
#define OMNI_FRAME_MAX 255u
#define OMNI_PAYLOAD_MAX 64u

/* omni_rx.kind */
#define OMNI_RX_DROP 0u      /* refused or dropped; status says why */
#define OMNI_RX_DATA 1u      /* new DATA: schema, payload */
#define OMNI_RX_DUPLICATE 2u /* a retransmission: not delivered again (reply may hold its ACK) */
#define OMNI_RX_CONTROL 3u   /* a PING */
#define OMNI_RX_ACK 4u       /* an ACK of seq */
#define OMNI_RX_JOIN 5u      /* gateway: a JOIN_REQ (reply holds the JOIN_ACK); node: the session is up */

typedef struct {
    int32_t status;           /* 0, or a negative roclink status when kind is DROP */
    uint8_t kind;             /* OMNI_RX_* */
    uint8_t schema;
    uint8_t seq;
    uint8_t payload_len;
    uint16_t node;            /* the node address: the sender at a gateway, ourselves at a node */
    uint8_t session_started;  /* gateway: a new session (not a repeated JOIN_REQ); node: joined */
    uint8_t authentic;        /* the frame verified (it may still have been dropped later) */
    uint32_t lifetime_s;      /* node, on JOIN: the session lifetime */
    uint16_t reply_len;       /* a frame to send back at once (JOIN_ACK or ACK), or 0 */
    uint8_t payload[OMNI_PAYLOAD_MAX];
    uint8_t reply[OMNI_FRAME_MAX];
} omni_rx;

/* ---------------------------------------------------------------- gateway */

typedef struct omni_gw omni_gw;

/*
 * Called whenever the gateway's persistent state must be stored before it
 * may continue (the frame-counter reservation, or a peer record that a
 * JOIN_REQ changed). Store omni_gw_export()'s bytes durably and return 0;
 * anything else makes the operation fail.
 */
typedef int (*omni_save_fn)(void *ctx);

/* NULL if the AES self-test fails or memory runs out. */
omni_gw *omni_gw_new(uint8_t net_id, uint16_t addr, uint32_t lifetime_s, uint16_t heartbeat_s,
                     omni_save_fn save, void *ctx);
/* Wipes all keys and frees. */
void omni_gw_free(omni_gw *gw);

/* The persistent state: "OMG1" | fcnt reservation (4) | count (1) | count x (node (2) | peer record (53)). */
size_t omni_gw_state_len(const omni_gw *gw);
int omni_gw_export(const omni_gw *gw, uint8_t *out, size_t cap);
/* Restores what omni_gw_export() wrote. Call before enrolling and before omni_gw_start(). */
int omni_gw_import(omni_gw *gw, const uint8_t *in, size_t len);

/*
 * Adds a bot with its provisioned chain key at `epoch`, unless the imported
 * state already has it (its key has ratcheted since: re-enrolling would roll
 * it back). Returns 1 if added, 0 if already known, negative on error.
 */
int omni_gw_enroll(omni_gw *gw, uint16_t node, const uint8_t key[16], uint32_t epoch);

/* After import and enrolment: skips the gateway counter forward (PROTOCOL.md 10.5). */
int omni_gw_start(omni_gw *gw, uint32_t seed);

/* One received frame. Fills `rx`; reply_len > 0 means send rx->reply back to the sender. */
void omni_gw_receive(omni_gw *gw, uint8_t *frame, size_t len, uint32_t now_ms, omni_rx *rx);

/*
 * Unsolicited session downlink to `node`, bound to its latest session DATA,
 * with the given seq. Returns the frame length, or a negative status
 * (ROCLINK_E_NO_SESSION before the node has sent a session DATA frame).
 */
int omni_gw_downlink(omni_gw *gw, uint16_t node, uint8_t schema, const uint8_t *data, size_t len,
                     int ack_req, uint8_t seq, uint8_t *out, size_t cap);

int omni_gw_session_active(const omni_gw *gw, uint16_t node);
void omni_gw_session_end(omni_gw *gw, uint16_t node);

/* ------------------------------------------------------------------- node */

typedef struct omni_node omni_node;

/* A simulated session-mode, always-listening node. `fcnt` is its next chain counter. */
omni_node *omni_node_new(uint8_t net_id, uint16_t node, uint16_t gateway, const uint8_t key[16],
                         uint32_t epoch, uint32_t fcnt, uint8_t first_seq);
void omni_node_free(omni_node *n);
/* Builds and seals a JOIN_REQ. Returns its length or a negative status. */
int omni_node_join(omni_node *n, uint8_t *out, size_t cap);
/* Builds and seals a DATA frame (session). */
int omni_node_data(omni_node *n, uint8_t schema, const uint8_t *data, size_t len, int ack_req,
                   uint8_t *out, size_t cap);
void omni_node_receive(omni_node *n, uint8_t *frame, size_t len, omni_rx *rx);
int omni_node_session_active(const omni_node *n);
/* The next chain counter (to continue from, the next time). */
uint32_t omni_node_fcnt(const omni_node *n);

/* A roclink status as text. */
const char *omni_status_str(int status);

/* sizeof(omni_rx), for the Rust side to check its mirror of the layout. */
size_t omni_rx_size(void);

#ifdef __cplusplus
}
#endif

#endif
