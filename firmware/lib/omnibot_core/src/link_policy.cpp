#include "link_policy.h"

namespace omni {

static bool reached(uint32_t now, uint32_t at) { return (int32_t)(now - at) >= 0; }

void LinkPolicy::start_joining(uint32_t now_ms) {
    phase_ = net_up_ ? LinkPhase::Joining : LinkPhase::Offline;
    tries_ = 0;
    next_at_ = now_ms;
}

void LinkPolicy::on_network(bool up, uint32_t now_ms) {
    if (up == net_up_) return;
    net_up_ = up;
    if (up && phase_ == LinkPhase::Offline) start_joining(now_ms);
    // Down: a session or a join in progress waits; poll() sends nothing meanwhile.
}

void LinkPolicy::on_joined(uint32_t now_ms, uint32_t lifetime_s) {
    phase_ = LinkPhase::Session;
    backoff_ms_ = 0;
    last_rx_ = now_ms;
    last_probe_ = now_ms;
    next_status_ = now_ms;  // at once: until the first STATUS there's no downlink binding
    session_start_ = now_ms;
    // 90% of the lifetime, in ms without overflow (lifetime_s is at most ~49 days here).
    uint64_t ms = (uint64_t)lifetime_s * 900u;
    rejoin_after_ms_ = ms > 0x7FFFFFFFu ? 0x7FFFFFFFu : (uint32_t)ms;
}

void LinkPolicy::on_gateway_frame(uint32_t now_ms) {
    if (phase_ == LinkPhase::Session) last_rx_ = now_ms;
}

LinkAction LinkPolicy::poll(uint32_t now_ms) {
    switch (phase_) {
        case LinkPhase::Offline:
            if (net_up_) start_joining(now_ms);
            return LinkAction::None;

        case LinkPhase::Session:
            // Dead first: no gateway frame for too long, even while the network is down.
            if (reached(now_ms, last_rx_ + t_.dead_after_ms) ||
                reached(now_ms, session_start_ + rejoin_after_ms_)) {
                start_joining(now_ms);
                return LinkAction::EndSession;
            }
            if (!net_up_ || !reached(now_ms, next_status_)) return LinkAction::None;
            next_status_ = now_ms + (active_ ? t_.status_active_ms : t_.status_idle_ms);
            if (reached(now_ms, last_rx_ + t_.probe_after_ms) &&
                reached(now_ms, last_probe_ + t_.probe_after_ms)) {
                last_probe_ = now_ms;
                return LinkAction::StatusAck;
            }
            return LinkAction::Status;

        case LinkPhase::Backoff:
            if (!reached(now_ms, next_at_)) return LinkAction::None;
            phase_ = LinkPhase::Joining;
            tries_ = 0;
            // fall through: join now
            [[fallthrough]];

        case LinkPhase::Joining:
            if (!net_up_ || !reached(now_ms, next_at_)) return LinkAction::None;
            if (tries_ >= t_.join_tries) {  // unanswered: back off, then a new JOIN_REQ
                backoff_ms_ = backoff_ms_ == 0 ? t_.backoff_min_ms : backoff_ms_ * 2u;
                if (backoff_ms_ > t_.backoff_max_ms) backoff_ms_ = t_.backoff_max_ms;
                phase_ = LinkPhase::Backoff;
                next_at_ = now_ms + backoff_ms_;
                return LinkAction::None;
            }
            next_at_ = now_ms + t_.join_wait_ms;
            return tries_++ == 0 ? LinkAction::NewJoin : LinkAction::ResendJoin;
    }
    return LinkAction::None;
}

}  // namespace omni
