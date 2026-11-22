// The drive controller: turns DRIVE and STOP commands into motor duties, and
// enforces every firmware-side limit (docs/ARCHITECTURE.md section 6):
//   - motors asleep until the link is authorized (the roclink session is joined);
//   - the speed cap, per-motor trim and acceleration ramps;
//   - the deadman timer: no valid DRIVE for deadman_ms ramps to zero, and
//     sleep_ms with nothing puts the drivers to sleep;
//   - a DRV8833 fault zeroes the outputs at once and holds the drivers asleep;
//   - the operator's motor self-test (the staging bench test): only from idle,
//     and STOP, a DRIVE, losing the session or a fault ends it.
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
    Testing = 6,  // running the motor self-test
};

// The motor self-test: the pin check (drivers asleep), then each motor
// forward and reverse in turn. Values are part of the wire format.
enum class TestResult : uint8_t {
    Passed = 0,       // every step ran (whether each wheel turned is for the operator to see)
    PinFault = 1,     // detail: bit i = motor pin i failed (motor i/2, IN1 if i even); bit 6 = FAULT low
    DriverFault = 2,  // detail: the step (0-5) when FAULT went low
    Aborted = 3,      // detail: a TestAbort
    Refused = 4,      // detail: a TestRefusal
};
enum class TestAbort : uint8_t { Stop = 1, SessionLost = 2, Drive = 3 };
enum class TestRefusal : uint8_t { Busy = 1, Fault = 2, NotAuthorized = 3 };
constexpr uint8_t kPinFaultLine = 0x40;  // PinFault detail: FAULT reads low with the drivers asleep

struct TestReport {
    uint8_t run;  // counts every start or refusal from 1 (wraps, skipping 0); 0 = none yet
    TestResult result;
    uint8_t detail;
};

// The self-test's steps: motor and direction, as in the staging bench test.
constexpr int kTestSteps = 6;
constexpr uint32_t kTestStepMs = 1000, kTestPauseMs = 500;
constexpr uint32_t kWheelStepMs = 2000;  // one step on its own (the operator's wheel buttons)
constexpr float kTestDuty = 0.4f;  // capped at max_duty

struct Outputs {
    float duty[kMotors];  // -1..1 per motor, after limits, trim and polarity
    bool awake;           // drive nSLEEP high
    // Run the pin self-test now (drivers asleep, nothing applied), then call
    // pin_check_done() with the result.
    bool pin_check;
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

    // The operator's SELFTEST. Starts only when authorized, idle and still;
    // otherwise it's refused (the refusal is a TestReport too). Ignored while
    // a test runs. The test drives the motors itself: DRIVE, STOP or losing
    // the session abort it. `only_step` 0-5 runs just that step (one motor,
    // one direction, for kWheelStepMs); -1 runs them all.
    void start_self_test(uint32_t now_ms, int only_step = -1);
    // The pin check that tick() asked for: `bad` as TestResult::PinFault's detail.
    void pin_check_done(uint8_t bad, uint32_t now_ms);
    bool testing() const { return testing_; }
    TestReport last_test() const { return report_; }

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
    void finish_test(TestResult r, uint8_t detail);
    bool test_tick(uint32_t now_ms, Outputs *out);  // false: the test just ended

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

    bool testing_ = false;
    bool test_pins_ = true;          // in the pin check (else spinning)
    bool test_pin_asked_ = false;    // tick() has asked for it
    int test_step_ = 0;
    int test_only_ = -1;             // the one step to run, or -1 for all
    bool test_on_ = false;           // a motor is running (else pausing)
    uint32_t test_at_ = 0;           // when the step or pause ends
    TestReport report_ = {0, TestResult::Passed, 0};
};

}  // namespace omni
