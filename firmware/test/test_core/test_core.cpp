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

static void test_mix_rotate_clockwise_spins_all_wheels_equally() {
    Config cfg;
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
    TEST_ASSERT_FLOAT_WITHIN(kEps, (-0.5f + 0.6f) / 1.6f, w[0]);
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
        if (s == msg::kSchemaDrive || s == msg::kSchemaStop) continue;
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

int main() {
    UNITY_BEGIN();
    RUN_TEST(test_mix_forward_uses_front_wheels_only);
    RUN_TEST(test_mix_strafe_right);
    RUN_TEST(test_mix_rotate_clockwise_spins_all_wheels_equally);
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
    return UNITY_END();
}
