// The drive controller: turns DRIVE and STOP commands into motor duties, and
// enforces every firmware-side limit (docs/ARCHITECTURE.md section 6):
//   - motors asleep until the link is authorized (the roclink session is joined);
//   - the speed cap, per-motor trim and acceleration ramps;
//   - the deadman timer: no valid DRIVE for deadman_ms ramps to zero, and
//     sleep_ms with nothing puts the drivers to sleep;
//   - a DRV8833 fault zeroes the outputs at once and holds the drivers asleep.
//
// Single-threaded and clock-free: the caller passes `now_ms` (any free-running
// millisecond counter; wrap-around is handled) and serializes calls.
#pragma once

#include <stdint.h>

#include "omni_config.h"
#include "omni_kinematics.h"

namespace omni {

// Reported in STATUS; values are part of the wire format.
enum class State : uint8_t {
    Booting = 0,  // set by the firmware before the controller runs
    Joining = 1,  // not authorized: no session yet, motors asleep
    Idle = 2,     // authorized, not moving
    Driving = 3,  // a fresh DRIVE with a non-zero command
    Deadman = 4,  // was driving, and DRIVE frames stopped arriving
    Fault = 5,    // a DRV8833 reported a fault: held asleep
};

struct Outputs {
    float duty[kMotors];  // -1..1 per motor, after limits, trim and polarity
    bool awake;           // drive nSLEEP high
};

class DriveController {
public:
    explicit DriveController(const Config &cfg);

    // The link is authorized (session joined) or not. Losing it stops the
    // motors at once and forgets the last command.
    void set_authorized(bool authorized, uint32_t now_ms);

    // A valid DRIVE. Ignored while not authorized.
    void drive(const Twist &t, uint32_t now_ms);

    // A STOP, or a DRIVE with estop set: ramp to zero, until the next DRIVE.
    void stop(uint32_t now_ms);

    // Advances ramps and timers. Call at a steady rate (100-500 Hz).
    // `fault_active` is the nFAULT line (true = some driver reports a fault).
    void tick(uint32_t now_ms, bool fault_active, Outputs *out);

    State state() const { return state_; }
    // Milliseconds since the last DRIVE, saturated at 255 (255 also if none yet).
    uint8_t cmd_age_ms(uint32_t now_ms) const;
    // A fault is active or was seen within fault_report_ms.
    bool fault_recent(uint32_t now_ms) const;
    // The last outputs, in -100..100, in the bot's own sign (before polarity).
    void duty_percent(int8_t out[kMotors]) const;

    const Config &config() const { return cfg_; }

private:
    float step_toward(float cur, float tgt, float dt_s) const;
    float shape(int motor, float x) const;  // cap, trim, min duty

    Config cfg_;
    bool authorized_ = false;
    bool have_cmd_ = false;      // a DRIVE has arrived since authorization
    bool stopped_ = false;       // STOP after the last DRIVE
    bool cmd_nonzero_ = false;   // the last DRIVE asked for motion
    bool have_activity_ = false;
    uint32_t last_cmd_ms_ = 0;      // last DRIVE
    uint32_t last_activity_ms_ = 0; // last DRIVE or STOP
    bool have_tick_ = false;
    uint32_t last_tick_ms_ = 0;
    bool fault_seen_ = false;
    uint32_t fault_ms_ = 0;      // last time nFAULT was active
    float cmd_[kMotors] = {0, 0, 0};      // mixed wheel speeds of the last DRIVE
    float current_[kMotors] = {0, 0, 0};  // ramped wheel speeds
    float shaped_[kMotors] = {0, 0, 0};   // last outputs before polarity
    State state_ = State::Joining;
};

}  // namespace omni
