// When the bot's roclink link does what (docs/ARCHITECTURE.md section 5.3,
// roclink PROTOCOL.md 10.8): joining, resending and backing off, the STATUS
// rate, liveness probes, and deciding a session is dead.
//
// Portable and clock-free like the drive controller: the firmware tells it
// what happened and asks it, once per loop, what to do next. It never sends
// anything itself, so it can be tested on the host.
#pragma once

#include <stdint.h>

namespace omni {

struct LinkTiming {
    uint32_t join_wait_ms = 300;     // wait for a JOIN_ACK before resending the same JOIN_REQ
    uint8_t join_tries = 2;          // sends of one JOIN_REQ (the first and a resend)
    uint32_t backoff_min_ms = 1000;  // then wait, doubling, before a new JOIN_REQ
    uint32_t backoff_max_ms = 8000;  // short cap: a bot should be back quickly after a Pi restart
    uint32_t status_active_ms = 200; // STATUS while moving (each one also moves the downlink binding)
    uint32_t status_idle_ms = 1000;  // STATUS while idle
    uint32_t probe_after_ms = 1000;  // no gateway frame for this long: ask for an ACK on the next STATUS
    uint32_t dead_after_ms = 3500;   // no gateway frame for this long: the session is gone, join again
};

enum class LinkAction : uint8_t {
    None,
    NewJoin,     // build, seal and send a new JOIN_REQ (the next chain counter)
    ResendJoin,  // send the same sealed JOIN_REQ bytes again
    Status,      // send a STATUS
    StatusAck,   // send a STATUS with ACK_REQ: a liveness probe
    EndSession,  // end the session (motors unauthorized); a new join follows
};

enum class LinkPhase : uint8_t { Offline, Joining, Backoff, Session };

class LinkPolicy {
public:
    explicit LinkPolicy(const LinkTiming &t = LinkTiming()) : t_(t) {}

    // The network (Wi-Fi) is up or down. Nothing is sent while it's down; a
    // session survives a short drop if the gateway is heard again in time.
    void on_network(bool up, uint32_t now_ms);

    // A JOIN_ACK started a session. `lifetime_s` from the JOIN_ACK: the bot
    // re-joins at 90% of it.
    void on_joined(uint32_t now_ms, uint32_t lifetime_s);

    // A gateway frame was opened (authenticated) under the current session:
    // proof the gateway still has it, whatever the frame was.
    void on_gateway_frame(uint32_t now_ms);

    // The bot is moving: STATUS at the faster rate.
    void set_active(bool active) { active_ = active; }

    // What to do now; at most one action per call. Call every loop.
    LinkAction poll(uint32_t now_ms);

    LinkPhase phase() const { return phase_; }
    bool in_session() const { return phase_ == LinkPhase::Session; }
    uint32_t backoff_ms() const { return backoff_ms_; }

private:
    void start_joining(uint32_t now_ms);

    LinkTiming t_;
    LinkPhase phase_ = LinkPhase::Offline;
    bool net_up_ = false;
    bool active_ = false;
    uint8_t tries_ = 0;          // sends of the current JOIN_REQ
    uint32_t next_at_ = 0;       // Joining/Backoff: when to act next
    uint32_t backoff_ms_ = 0;
    uint32_t last_rx_ = 0;       // last gateway frame in this session
    uint32_t last_probe_ = 0;
    uint32_t next_status_ = 0;
    uint32_t session_start_ = 0;
    uint32_t rejoin_after_ms_ = 0;
};

}  // namespace omni
