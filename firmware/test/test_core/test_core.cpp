// Host tests for the portable core: pio test -e native
#include <math.h>
#include <unity.h>

#include "drive_controller.h"
#include "omni_kinematics.h"
#include "omni_messages.h"

using namespace omni;

void setUp() {}
void tearDown() {}

static const float kEps = 1e-3f;

// ---------------------------------------------------------------- kinematics

static void test_mix_forward_uses_front_wheels_only() {
    Config cfg;
    float w[kMotors];
    mix(cfg, Twist{0, 1, 0}, w);
    TEST_ASSERT_FLOAT_WITHIN(kEps, cosf(30 * M_PI / 180), w[0]);
    TEST_ASSERT_FLOAT_WITHIN(kEps, -cosf(30 * M_PI / 180), w[1]);
    TEST_ASSERT_FLOAT_WITHIN(kEps, 0.0f, w[2]);
}

static void test_mix_strafe_right() {
    Config cfg;
    float w[kMotors];
    mix(cfg, Twist{1, 0, 0}, w);
    // -sin(a): 30 -> -0.5, 150 -> -0.5, 270 -> +1
    TEST_ASSERT_FLOAT_WITHIN(kEps, -0.5f, w[0]);
    TEST_ASSERT_FLOAT_WITHIN(kEps, -0.5f, w[1]);
    TEST_ASSERT_FLOAT_WITHIN(kEps, 1.0f, w[2]);
}

static void test_mix_rotate_uses_the_back_wheel_only() {
    Config cfg;
    float w[kMotors];
    mix(cfg, Twist{0, 0, 1}, w);  // clockwise: the back wheel in reverse
    TEST_ASSERT_FLOAT_WITHIN(kEps, 0.0f, w[0]);
    TEST_ASSERT_FLOAT_WITHIN(kEps, 0.0f, w[1]);
    TEST_ASSERT_FLOAT_WITHIN(kEps, -cfg.rotate_gain, w[2]);
    mix(cfg, Twist{0, 0, -1}, w);
    TEST_ASSERT_FLOAT_WITHIN(kEps, cfg.rotate_gain, w[2]);
}

static void test_mix_rotate_on_all_wheels_spins_in_place() {
    Config cfg;
    for (int i = 0; i < kMotors; i++) cfg.spin_wheels[i] = 1.0f;
    float w[kMotors];
    mix(cfg, Twist{0, 0, 1}, w);
    for (int i = 0; i < kMotors; i++) TEST_ASSERT_FLOAT_WITHIN(kEps, -cfg.rotate_gain, w[i]);
}

static void test_mix_normalizes_keeping_ratios() {
    Config cfg;
    float w[kMotors];
    mix(cfg, Twist{1, 0, -1}, w);  // strafe + spin: back wheel would be 1.6
    float peak = 0;
    for (int i = 0; i < kMotors; i++) peak = fmaxf(peak, fabsf(w[i]));
    TEST_ASSERT_FLOAT_WITHIN(kEps, 1.0f, peak);
    TEST_ASSERT_FLOAT_WITHIN(kEps, 1.0f, w[2]);
    TEST_ASSERT_FLOAT_WITHIN(kEps, -0.5f / 1.6f, w[0]);  // no spin on M0 (spin_wheels)
}

static void test_mix_clamps_and_rejects_nan() {
    Config cfg;
    float w[kMotors];
    mix(cfg, Twist{NAN, 5.0f, 0}, w);
    float ref[kMotors];
    mix(cfg, Twist{0, 1, 0}, ref);
    for (int i = 0; i < kMotors; i++) TEST_ASSERT_FLOAT_WITHIN(kEps, ref[i], w[i]);
}

static void test_sanitize_limits() {
    Config cfg;
    cfg.max_duty = 3.0f;
    cfg.min_duty = 2.0f;
    cfg.trim[1] = 0.0f;
    cfg.deadman_ms = 0;
    sanitize(cfg);
    TEST_ASSERT_FLOAT_WITHIN(kEps, 1.0f, cfg.max_duty);
    TEST_ASSERT_FLOAT_WITHIN(kEps, 1.0f, cfg.min_duty);
    TEST_ASSERT_FLOAT_WITHIN(kEps, 0.5f, cfg.trim[1]);
    TEST_ASSERT_EQUAL_UINT32(50, cfg.deadman_ms);
}

// ---------------------------------------------------------------- controller

// Runs the controller at 5 ms ticks from `from` to `to` (exclusive of from).
static uint32_t run(DriveController &dc, uint32_t from, uint32_t to, Outputs &o, bool fault = false) {
    for (uint32_t t = from + 5; t <= to; t += 5) dc.tick(t, fault, &o);
    return to;
}

static void test_asleep_until_authorized() {
    DriveController dc{Config{}};
    Outputs o;
    dc.drive(Twist{0, 1, 0}, 0);  // ignored: no session
    run(dc, 0, 100, o);
    TEST_ASSERT_FALSE(o.awake);
    TEST_ASSERT_EQUAL(State::Joining, dc.state());
    for (int i = 0; i < kMotors; i++) TEST_ASSERT_EQUAL_FLOAT(0.0f, o.duty[i]);
}

static void test_ramps_up_and_caps() {
    Config cfg;  // max_duty 0.8, accel 4/s
    DriveController dc{cfg};
    Outputs o;
    dc.set_authorized(true, 0);
    dc.tick(0, false, &o);
    dc.drive(Twist{1, 0, 0}, 0);  // back wheel target 1.0
    dc.tick(5, false, &o);
    TEST_ASSERT_TRUE(o.awake);
    TEST_ASSERT_FLOAT_WITHIN(kEps, 0.02f * 0.8f, o.duty[2]);  // 4/s * 5 ms
    // keep the command fresh while ramping
    for (uint32_t t = 10; t <= 400; t += 5) {
        if (t % 30 == 0) dc.drive(Twist{1, 0, 0}, t);
        dc.tick(t, false, &o);
    }
    TEST_ASSERT_FLOAT_WITHIN(kEps, 0.8f, o.duty[2]);
    TEST_ASSERT_EQUAL(State::Driving, dc.state());
    int8_t pct[kMotors];
    dc.duty_percent(pct);
    TEST_ASSERT_EQUAL_INT8(80, pct[2]);
}

static void test_deadman_ramps_to_zero_then_sleeps() {
    DriveController dc{Config{}};
    Outputs o;
    dc.set_authorized(true, 0);
    dc.tick(0, false, &o);
    for (uint32_t t = 5; t <= 300; t += 5) {
        if (t % 30 == 0 && t <= 240) dc.drive(Twist{0, 1, 0}, t);
        dc.tick(t, false, &o);
    }
    // last DRIVE at 240; still fresh at 300 (60 ms old)
    TEST_ASSERT_TRUE(fabsf(o.duty[0]) > 0.5f);
    run(dc, 300, 490, o);  // exactly 250 ms old: still fresh
    TEST_ASSERT_EQUAL(State::Driving, dc.state());
    run(dc, 490, 495, o);  // older than deadman_ms
    TEST_ASSERT_EQUAL(State::Deadman, dc.state());
    run(dc, 495, 700, o);  // decel 8/s brings it to zero within 125 ms
    for (int i = 0; i < kMotors; i++) TEST_ASSERT_EQUAL_FLOAT(0.0f, o.duty[i]);
    TEST_ASSERT_TRUE(o.awake);  // within sleep_ms of the last DRIVE
    run(dc, 700, 1250, o);
    TEST_ASSERT_FALSE(o.awake);
    TEST_ASSERT_EQUAL_UINT8(255, dc.cmd_age_ms(1250));
}

static void test_stop_ramps_down_and_new_drive_resumes() {
    DriveController dc{Config{}};
    Outputs o;
    dc.set_authorized(true, 0);
    dc.tick(0, false, &o);
    for (uint32_t t = 5; t <= 300; t += 5) {
        if (t % 30 == 0) dc.drive(Twist{0, 1, 0}, t);
        dc.tick(t, false, &o);
    }
    dc.stop(300);
    run(dc, 300, 450, o);
    for (int i = 0; i < kMotors; i++) TEST_ASSERT_EQUAL_FLOAT(0.0f, o.duty[i]);
    TEST_ASSERT_EQUAL(State::Idle, dc.state());
    dc.drive(Twist{0, 1, 0}, 450);
    dc.tick(455, false, &o);
    TEST_ASSERT_TRUE(o.duty[0] > 0.0f);
}

static void test_fault_cuts_at_once_and_holds() {
    DriveController dc{Config{}};  // fault_hold 500 ms
    Outputs o;
    dc.set_authorized(true, 0);
    dc.tick(0, false, &o);
    for (uint32_t t = 5; t <= 300; t += 5) {
        if (t % 30 == 0) dc.drive(Twist{0, 1, 0}, t);
        dc.tick(t, false, &o);
    }
    dc.tick(305, true, &o);  // nFAULT
    TEST_ASSERT_FALSE(o.awake);
    TEST_ASSERT_EQUAL(State::Fault, dc.state());
    for (int i = 0; i < kMotors; i++) TEST_ASSERT_EQUAL_FLOAT(0.0f, o.duty[i]);
    // fresh DRIVEs keep coming, but the hold wins until 805
    for (uint32_t t = 310; t < 805; t += 5) {
        if (t % 30 == 0) dc.drive(Twist{0, 1, 0}, t);
        dc.tick(t, false, &o);
        TEST_ASSERT_FALSE(o.awake);
    }
    dc.drive(Twist{0, 1, 0}, 805);
    dc.tick(810, false, &o);
    TEST_ASSERT_TRUE(o.awake);
    TEST_ASSERT_TRUE(dc.fault_recent(810));
    TEST_ASSERT_FALSE(dc.fault_recent(305 + 2000));
}

static void test_deauthorize_stops_immediately() {
    DriveController dc{Config{}};
    Outputs o;
    dc.set_authorized(true, 0);
    dc.tick(0, false, &o);
    for (uint32_t t = 5; t <= 300; t += 5) {
        if (t % 30 == 0) dc.drive(Twist{0, 1, 0}, t);
        dc.tick(t, false, &o);
    }
    dc.set_authorized(false, 300);
    dc.tick(305, false, &o);
    TEST_ASSERT_FALSE(o.awake);
    for (int i = 0; i < kMotors; i++) TEST_ASSERT_EQUAL_FLOAT(0.0f, o.duty[i]);
}

static void test_invert_flips_output_not_report() {
    Config cfg;
    cfg.invert[0] = true;
    DriveController dc{cfg};
    Outputs o;
    dc.set_authorized(true, 0);
    dc.tick(0, false, &o);
    dc.drive(Twist{0, 1, 0}, 0);
    dc.tick(50, false, &o);
    int8_t pct[kMotors];
    dc.duty_percent(pct);
    TEST_ASSERT_TRUE(o.duty[0] < 0.0f);
    TEST_ASSERT_TRUE(pct[0] > 0);
}

static void test_min_duty_and_trim() {
    Config cfg;
    cfg.min_duty = 0.2f;
    cfg.max_duty = 1.0f;
    cfg.trim[2] = 0.5f;
    cfg.accel_per_s = 50.0f;
    DriveController dc{cfg};
    Outputs o;
    dc.set_authorized(true, 0);
    dc.tick(0, false, &o);
    dc.drive(Twist{1, 0, 0}, 0);  // back wheel 1.0
    dc.tick(50, false, &o);
    TEST_ASSERT_FLOAT_WITHIN(kEps, 0.2f + 0.8f * 0.5f, o.duty[2]);
}

static void test_wraparound_clock() {
    DriveController dc{Config{}};
    Outputs o;
    const uint32_t t0 = 0xFFFFFF00u;
    dc.set_authorized(true, t0);
    dc.tick(t0, false, &o);
    dc.drive(Twist{0, 1, 0}, t0);
    dc.tick(t0 + 100, false, &o);  // still fresh
    TEST_ASSERT_EQUAL(State::Driving, dc.state());
    dc.tick(t0 + 400, false, &o);  // wrapped past 0, stale
    TEST_ASSERT_EQUAL(State::Deadman, dc.state());
}

// ---------------------------------------------------------------- messages

static void test_decode_drive() {
    const uint8_t p[] = {(uint8_t)-50, 100, 0, 0};
    msg::Command c = msg::decode(msg::kSchemaDrive, p, sizeof p);
    TEST_ASSERT_EQUAL(msg::Kind::Drive, c.kind);
    TEST_ASSERT_FLOAT_WITHIN(kEps, -0.5f, c.twist.vx);
    TEST_ASSERT_FLOAT_WITHIN(kEps, 1.0f, c.twist.vy);
}

static void test_decode_rejects_bad_drive() {
    const uint8_t out_of_range[] = {101, 0, 0, 0};
    const uint8_t neg_range[] = {(uint8_t)-101, 0, 0, 0};
    const uint8_t bad_flags[] = {0, 0, 0, 0x02};
    const uint8_t too_long[] = {0, 0, 0, 0, 0};
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaDrive, out_of_range, 4).kind);
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaDrive, neg_range, 4).kind);
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaDrive, bad_flags, 4).kind);
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaDrive, too_long, 5).kind);
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaDrive, too_long, 3).kind);
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaDrive, nullptr, 4).kind);
}

static void test_decode_estop_and_stop() {
    const uint8_t estop[] = {0, 100, 0, msg::kDriveFlagEstop};
    TEST_ASSERT_EQUAL(msg::Kind::Stop, msg::decode(msg::kSchemaDrive, estop, 4).kind);
    const uint8_t stop[] = {0x77};  // any reason stops
    msg::Command c = msg::decode(msg::kSchemaStop, stop, 1);
    TEST_ASSERT_EQUAL(msg::Kind::Stop, c.kind);
    TEST_ASSERT_EQUAL_UINT8(0x77, c.reason);
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaStop, stop, 0).kind);
}

static void test_decode_rejects_unknown_schemas() {
    const uint8_t p[] = {0, 0, 0, 0};
    for (int s = 0; s < 256; s++) {
        if (s == msg::kSchemaDrive || s == msg::kSchemaStop || s == msg::kSchemaSelfTest) continue;
        for (size_t len = 0; len <= 4; len++) {
            TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode((uint8_t)s, p, len).kind);
        }
    }
}

static void test_encode_status() {
    msg::Status s{State::Driving, -61, 33, msg::kFaultDriver, {80, -80, 0}};
    uint8_t buf[msg::kStatusLen];
    TEST_ASSERT_EQUAL(0, msg::encode_status(s, buf, 7));
    TEST_ASSERT_EQUAL(msg::kStatusLen, msg::encode_status(s, buf, sizeof buf));
    const uint8_t want[] = {1, 3, (uint8_t)-61, 33, 1, 80, (uint8_t)-80, 0};
    TEST_ASSERT_EQUAL_HEX8_ARRAY(want, buf, sizeof want);
}

// ----------------------------------------------------------------- self-test

// An authorized, idle controller at t = 100.
static DriveController idle_dc(const Config &cfg, Outputs &o) {
    DriveController dc{cfg};
    dc.set_authorized(true, 0);
    run(dc, 0, 100, o);
    return dc;
}

// Ticks to `to`, recording each distinct (motor, direction) that runs, in the
// bot's own sign (duty_percent), into steps[]; returns how many.
static int record(DriveController &dc, uint32_t from, uint32_t to, Outputs &o, int steps[][2], int cap) {
    int n = 0, last_m = -1, last_d = 0;
    for (uint32_t t = from + 5; t <= to; t += 5) {
        dc.tick(t, false, &o);
        int8_t pct[kMotors];
        dc.duty_percent(pct);
        int m = -1, d = 0, running = 0;
        for (int i = 0; i < kMotors; i++) {
            if (pct[i] != 0) {
                m = i;
                d = pct[i] > 0 ? 1 : -1;
                running++;
            }
        }
        TEST_ASSERT_TRUE(running <= 1);  // one motor at a time
        if (m >= 0) TEST_ASSERT_TRUE(o.awake);
        if (m >= 0 && (m != last_m || d != last_d) && n < cap) {
            steps[n][0] = m;
            steps[n][1] = d;
            n++;
        }
        last_m = m;
        last_d = d;
    }
    return n;
}

static void test_self_test_runs_each_motor_both_ways() {
    Config cfg;
    cfg.invert[1] = true;
    Outputs o;
    DriveController dc = idle_dc(cfg, o);
    dc.start_self_test(100);
    TEST_ASSERT_TRUE(dc.testing());
    dc.tick(105, false, &o);
    TEST_ASSERT_TRUE(o.pin_check);  // first: the pin check, drivers asleep
    TEST_ASSERT_FALSE(o.awake);
    TEST_ASSERT_EQUAL(State::Testing, dc.state());
    dc.pin_check_done(0, 105);
    dc.tick(110, false, &o);
    TEST_ASSERT_FALSE(o.pin_check);  // asked once only

    // Step k runs from 605 + 1500 k for 1 s. Motor 1 is inverted: its output
    // flips, the report doesn't.
    for (uint32_t t = 115; t <= 3700; t += 5) {
        dc.tick(t, false, &o);
        if (t == 3700) {  // step 2: motor 1 forward
            int8_t pct[kMotors];
            dc.duty_percent(pct);
            TEST_ASSERT_EQUAL_INT8(40, pct[1]);
            TEST_ASSERT_FLOAT_WITHIN(kEps, -0.4f, o.duty[1]);
        }
    }
    int steps[8][2];
    const int n = record(dc, 3700, 9200, o, steps, 8);
    TEST_ASSERT_EQUAL(4, n);  // steps 2-5 (0 and 1 ran above)
    const int want[4][2] = {{1, 1}, {1, -1}, {2, 1}, {2, -1}};
    for (int i = 0; i < 4; i++) {
        TEST_ASSERT_EQUAL(want[i][0], steps[i][0]);
        TEST_ASSERT_EQUAL(want[i][1], steps[i][1]);
    }
    TEST_ASSERT_FALSE(dc.testing());
    TEST_ASSERT_EQUAL(State::Idle, dc.state());
    TestReport r = dc.last_test();
    TEST_ASSERT_EQUAL_UINT8(1, r.run);
    TEST_ASSERT_EQUAL(TestResult::Passed, r.result);
    // Still afterwards: the DRIVE before the test is forgotten.
    run(dc, 9200, 9500, o);
    for (int i = 0; i < kMotors; i++) TEST_ASSERT_EQUAL_FLOAT(0.0f, o.duty[i]);
}

static void test_self_test_timing_and_order() {
    Outputs o;
    DriveController dc = idle_dc(Config{}, o);
    dc.start_self_test(100);
    dc.tick(105, false, &o);
    dc.pin_check_done(0, 105);
    int steps[8][2];
    const int n = record(dc, 105, 9200, o, steps, 8);
    TEST_ASSERT_EQUAL(kTestSteps, n);
    const int want[kTestSteps][2] = {{0, 1}, {0, -1}, {1, 1}, {1, -1}, {2, 1}, {2, -1}};
    for (int i = 0; i < kTestSteps; i++) {
        TEST_ASSERT_EQUAL(want[i][0], steps[i][0]);
        TEST_ASSERT_EQUAL(want[i][1], steps[i][1]);
    }
    TEST_ASSERT_EQUAL(TestResult::Passed, dc.last_test().result);
}

static void test_self_test_one_wheel() {
    Outputs o;
    DriveController dc = idle_dc(Config{}, o);
    dc.start_self_test(100, 3);  // motor 1, reverse
    dc.tick(105, false, &o);
    TEST_ASSERT_TRUE(o.pin_check);  // the pin check still runs first
    dc.pin_check_done(0, 105);
    int steps[4][2];
    const int n = record(dc, 105, 2600, o, steps, 4);  // runs 605..2605
    TEST_ASSERT_EQUAL(1, n);
    TEST_ASSERT_EQUAL(1, steps[0][0]);
    TEST_ASSERT_EQUAL(-1, steps[0][1]);
    TEST_ASSERT_TRUE(dc.testing());
    record(dc, 2600, 4000, o, steps, 4);
    TEST_ASSERT_FALSE(dc.testing());
    TEST_ASSERT_EQUAL(TestResult::Passed, dc.last_test().result);
    for (int i = 0; i < kMotors; i++) TEST_ASSERT_EQUAL_FLOAT(0.0f, o.duty[i]);
}

static void test_self_test_duty_is_capped() {
    Config cfg;
    cfg.max_duty = 0.3f;
    Outputs o;
    DriveController dc = idle_dc(cfg, o);
    dc.start_self_test(100);
    dc.tick(105, false, &o);
    dc.pin_check_done(0, 105);
    run(dc, 105, 700, o);  // step 0 runs from 605
    TEST_ASSERT_FLOAT_WITHIN(kEps, 0.3f, o.duty[0]);
}

static void test_self_test_refusals() {
    Outputs o;
    DriveController off{Config{}};
    off.start_self_test(0);
    TEST_ASSERT_FALSE(off.testing());
    TEST_ASSERT_EQUAL(TestResult::Refused, off.last_test().result);
    TEST_ASSERT_EQUAL_UINT8((uint8_t)TestRefusal::NotAuthorized, off.last_test().detail);

    DriveController dc = idle_dc(Config{}, o);
    dc.drive(Twist{0, 1, 0}, 100);
    dc.tick(105, false, &o);
    dc.start_self_test(105);
    TEST_ASSERT_FALSE(dc.testing());
    TEST_ASSERT_EQUAL_UINT8((uint8_t)TestRefusal::Busy, dc.last_test().detail);
    TEST_ASSERT_EQUAL_UINT8(1, dc.last_test().run);

    DriveController f = idle_dc(Config{}, o);
    f.tick(105, true, &o);  // nFAULT
    f.start_self_test(105);
    TEST_ASSERT_FALSE(f.testing());
    TEST_ASSERT_EQUAL_UINT8((uint8_t)TestRefusal::Fault, f.last_test().detail);
}

static void test_self_test_pin_fault_runs_no_motor() {
    Outputs o;
    DriveController dc = idle_dc(Config{}, o);
    dc.start_self_test(100);
    dc.tick(105, false, &o);
    dc.pin_check_done(0x05 | kPinFaultLine, 105);
    TEST_ASSERT_FALSE(dc.testing());
    TEST_ASSERT_EQUAL(TestResult::PinFault, dc.last_test().result);
    TEST_ASSERT_EQUAL_HEX8(0x45, dc.last_test().detail);
    run(dc, 105, 3000, o);
    TEST_ASSERT_FALSE(o.awake);
    for (int i = 0; i < kMotors; i++) TEST_ASSERT_EQUAL_FLOAT(0.0f, o.duty[i]);
}

// A test with step 0 running at t = 700.
static DriveController spinning(Outputs &o) {
    DriveController dc = idle_dc(Config{}, o);
    dc.start_self_test(100);
    dc.tick(105, false, &o);
    dc.pin_check_done(0, 105);
    run(dc, 105, 700, o);
    TEST_ASSERT_TRUE(o.awake);
    return dc;
}

static void test_self_test_aborts() {
    Outputs o;
    DriveController a = spinning(o);
    a.stop(700);
    a.tick(705, false, &o);
    TEST_ASSERT_FALSE(a.testing());
    TEST_ASSERT_EQUAL(TestResult::Aborted, a.last_test().result);
    TEST_ASSERT_EQUAL_UINT8((uint8_t)TestAbort::Stop, a.last_test().detail);
    for (int i = 0; i < kMotors; i++) TEST_ASSERT_EQUAL_FLOAT(0.0f, o.duty[i]);

    DriveController b = spinning(o);
    b.drive(Twist{0, 1, 0}, 700);  // ends the test, then drives as asked
    b.tick(705, false, &o);
    TEST_ASSERT_EQUAL_UINT8((uint8_t)TestAbort::Drive, b.last_test().detail);
    TEST_ASSERT_EQUAL(State::Driving, b.state());

    DriveController c = spinning(o);
    c.set_authorized(false, 700);
    c.tick(705, false, &o);
    TEST_ASSERT_EQUAL_UINT8((uint8_t)TestAbort::SessionLost, c.last_test().detail);
    TEST_ASSERT_FALSE(o.awake);

    DriveController d = spinning(o);
    d.tick(705, true, &o);  // nFAULT during step 0
    TEST_ASSERT_EQUAL(TestResult::DriverFault, d.last_test().result);
    TEST_ASSERT_EQUAL_UINT8(0, d.last_test().detail);
    TEST_ASSERT_EQUAL(State::Fault, d.state());
    TEST_ASSERT_FALSE(o.awake);

    // A second start while one runs is ignored: the test carries on.
    DriveController e = spinning(o);
    e.start_self_test(700);
    TEST_ASSERT_TRUE(e.testing());
    TEST_ASSERT_EQUAL_UINT8(0, e.last_test().run);
}

static void test_decode_self_test_and_encode_report() {
    const uint8_t motors[] = {msg::kSelfTestMotors};
    TEST_ASSERT_EQUAL(msg::Kind::SelfTest, msg::decode(msg::kSchemaSelfTest, motors, 1).kind);
    TEST_ASSERT_EQUAL(-1, msg::decode(msg::kSchemaSelfTest, motors, 1).test_step);
    const uint8_t other[] = {3};
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaSelfTest, other, 1).kind);
    const uint8_t wheel[] = {msg::kSelfTestWheel, 5};
    TEST_ASSERT_EQUAL(msg::Kind::SelfTest, msg::decode(msg::kSchemaSelfTest, wheel, 2).kind);
    TEST_ASSERT_EQUAL(5, msg::decode(msg::kSchemaSelfTest, wheel, 2).test_step);
    const uint8_t wheel_bad[] = {msg::kSelfTestWheel, 6};
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaSelfTest, wheel_bad, 2).kind);
    const uint8_t wheel_short[] = {msg::kSelfTestWheel};
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaSelfTest, wheel_short, 1).kind);
    const uint8_t two[] = {1, 0};
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaSelfTest, two, 2).kind);
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaSelfTest, nullptr, 1).kind);
    TEST_ASSERT_EQUAL(msg::Kind::Invalid, msg::decode(msg::kSchemaTestReport, motors, 1).kind);  // up only

    TestReport r{7, TestResult::PinFault, 0x41};
    uint8_t buf[msg::kTestReportLen];
    TEST_ASSERT_EQUAL(0, msg::encode_test_report(r, buf, 3));
    TEST_ASSERT_EQUAL(msg::kTestReportLen, msg::encode_test_report(r, buf, sizeof buf));
    const uint8_t want[] = {1, 7, 1, 0x41};  // omnibot-proto's test expects these bytes
    TEST_ASSERT_EQUAL_HEX8_ARRAY(want, buf, sizeof want);
}

int main() {
    UNITY_BEGIN();
    RUN_TEST(test_mix_forward_uses_front_wheels_only);
    RUN_TEST(test_mix_strafe_right);
    RUN_TEST(test_mix_rotate_uses_the_back_wheel_only);
    RUN_TEST(test_mix_rotate_on_all_wheels_spins_in_place);
    RUN_TEST(test_mix_normalizes_keeping_ratios);
    RUN_TEST(test_mix_clamps_and_rejects_nan);
    RUN_TEST(test_sanitize_limits);
    RUN_TEST(test_asleep_until_authorized);
    RUN_TEST(test_ramps_up_and_caps);
    RUN_TEST(test_deadman_ramps_to_zero_then_sleeps);
    RUN_TEST(test_stop_ramps_down_and_new_drive_resumes);
    RUN_TEST(test_fault_cuts_at_once_and_holds);
    RUN_TEST(test_deauthorize_stops_immediately);
    RUN_TEST(test_invert_flips_output_not_report);
    RUN_TEST(test_min_duty_and_trim);
    RUN_TEST(test_wraparound_clock);
    RUN_TEST(test_decode_drive);
    RUN_TEST(test_decode_rejects_bad_drive);
    RUN_TEST(test_decode_estop_and_stop);
    RUN_TEST(test_decode_rejects_unknown_schemas);
    RUN_TEST(test_encode_status);
    RUN_TEST(test_self_test_runs_each_motor_both_ways);
    RUN_TEST(test_self_test_timing_and_order);
    RUN_TEST(test_self_test_one_wheel);
    RUN_TEST(test_self_test_duty_is_capped);
    RUN_TEST(test_self_test_refusals);
    RUN_TEST(test_self_test_pin_fault_runs_no_motor);
    RUN_TEST(test_self_test_aborts);
    RUN_TEST(test_decode_self_test_and_encode_report);
    return UNITY_END();
}
