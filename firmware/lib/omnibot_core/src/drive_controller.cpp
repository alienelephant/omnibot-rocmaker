#include "drive_controller.h"

#include <math.h>

namespace omni {

// true if a is at or after b, on a wrapping millisecond counter
static bool reached(uint32_t now, uint32_t deadline) { return (int32_t)(now - deadline) >= 0; }

DriveController::DriveController(const Config &cfg) : cfg_(cfg) { sanitize(cfg_); }

void DriveController::set_authorized(bool authorized, uint32_t now_ms) {
    (void)now_ms;
    authorized_ = authorized;
    have_cmd_ = false;
    stopped_ = false;
    cmd_nonzero_ = false;
    have_activity_ = false;
    for (int i = 0; i < kMotors; i++) {
        cmd_[i] = 0.0f;
        if (!authorized) current_[i] = 0.0f;
    }
}

void DriveController::drive(const Twist &t, uint32_t now_ms) {
    if (!authorized_) return;
    mix(cfg_, t, cmd_);
    cmd_nonzero_ = false;
    for (int i = 0; i < kMotors; i++) {
        if (cmd_[i] != 0.0f) cmd_nonzero_ = true;
    }
    have_cmd_ = true;
    stopped_ = false;
    last_cmd_ms_ = now_ms;
    have_activity_ = true;
    last_activity_ms_ = now_ms;
}

void DriveController::stop(uint32_t now_ms) {
    if (!authorized_) return;
    stopped_ = true;
    cmd_nonzero_ = false;
    for (int i = 0; i < kMotors; i++) cmd_[i] = 0.0f;
    have_activity_ = true;
    last_activity_ms_ = now_ms;
}

float DriveController::step_toward(float cur, float tgt, float dt_s) const {
    float rate;
    if (cur * tgt < 0.0f) {
        tgt = 0.0f;  // reversing: slow to zero first, at the decel rate
        rate = cfg_.decel_per_s;
    } else if (fabsf(tgt) > fabsf(cur)) {
        rate = cfg_.accel_per_s;
    } else {
        rate = cfg_.decel_per_s;
    }
    const float max_step = rate * dt_s;
    float d = tgt - cur;
    if (d > max_step) d = max_step;
    if (d < -max_step) d = -max_step;
    float next = cur + d;
    if (fabsf(next) < 1e-4f) next = 0.0f;
    return next;
}

float DriveController::shape(int motor, float x) const {
    const float m = fabsf(x) * cfg_.trim[motor];
    if (m < 1e-4f) return 0.0f;
    const float duty = cfg_.min_duty + (cfg_.max_duty - cfg_.min_duty) * m;
    return x < 0.0f ? -duty : duty;
}

void DriveController::tick(uint32_t now_ms, bool fault_active, Outputs *out) {
    float dt_s = 0.0f;
    if (have_tick_) {
        uint32_t dt = now_ms - last_tick_ms_;
        if (dt > 100) dt = 100;  // a stalled loop must not turn into one big step
        dt_s = (float)dt / 1000.0f;
    }
    have_tick_ = true;
    last_tick_ms_ = now_ms;

    if (fault_active) {
        fault_seen_ = true;
        fault_ms_ = now_ms;
    }
    const bool in_fault = fault_seen_ && !reached(now_ms, fault_ms_ + cfg_.fault_hold_ms);

    bool awake = false;
    if (!authorized_) {
        for (int i = 0; i < kMotors; i++) current_[i] = 0.0f;
        state_ = State::Joining;
    } else if (in_fault) {
        // The driver has already cut its outputs; sleeping also clears its latch.
        for (int i = 0; i < kMotors; i++) current_[i] = 0.0f;
        state_ = State::Fault;
    } else {
        const bool fresh = have_cmd_ && !stopped_ && !reached(now_ms, last_cmd_ms_ + cfg_.deadman_ms + 1);
        bool moving = false;
        for (int i = 0; i < kMotors; i++) {
            current_[i] = step_toward(current_[i], fresh ? cmd_[i] : 0.0f, dt_s);
            if (current_[i] != 0.0f) moving = true;
        }
        const bool recent = have_activity_ && !reached(now_ms, last_activity_ms_ + cfg_.sleep_ms + 1);
        awake = moving || recent;
        if (fresh) {
            state_ = cmd_nonzero_ ? State::Driving : State::Idle;
        } else if (have_cmd_ && !stopped_ && cmd_nonzero_) {
            state_ = State::Deadman;  // was moving, and the commands stopped
        } else {
            state_ = State::Idle;
        }
    }

    for (int i = 0; i < kMotors; i++) {
        shaped_[i] = awake ? shape(i, current_[i]) : 0.0f;
        out->duty[i] = cfg_.invert[i] ? -shaped_[i] : shaped_[i];
    }
    out->awake = awake;
}

uint8_t DriveController::cmd_age_ms(uint32_t now_ms) const {
    if (!have_cmd_) return 255;
    const uint32_t age = now_ms - last_cmd_ms_;
    return age > 255 ? 255 : (uint8_t)age;
}

bool DriveController::fault_recent(uint32_t now_ms) const {
    return fault_seen_ && !reached(now_ms, fault_ms_ + cfg_.fault_report_ms);
}

void DriveController::duty_percent(int8_t out[kMotors]) const {
    for (int i = 0; i < kMotors; i++) out[i] = (int8_t)lroundf(shaped_[i] * 100.0f);
}

}  // namespace omni
