// Host tests for the LED codes: pio test -e native
#include <unity.h>

#include "led_code.h"

using namespace omni;

void setUp() {}
void tearDown() {}

static LedInputs running(bool wifi, bool session) {
    LedInputs in;
    in.setup_done = true;
    in.wifi = wifi;
    in.session = session;
    return in;
}

static void test_booting_is_off() {
    LedInputs in;
    TEST_ASSERT_EQUAL(LedCode::Off, led_code(in));
}

static void test_failed_wins_even_before_setup_done() {
    LedInputs in;
    in.failed = true;
    TEST_ASSERT_EQUAL(LedCode::Fast, led_code(in));
    in = running(true, true);
    in.failed = true;
    TEST_ASSERT_EQUAL(LedCode::Fast, led_code(in));
}

static void test_connection_states() {
    TEST_ASSERT_EQUAL(LedCode::Slow, led_code(running(false, false)));
    TEST_ASSERT_EQUAL(LedCode::Medium, led_code(running(true, false)));
    TEST_ASSERT_EQUAL(LedCode::Solid, led_code(running(true, true)));
}

static void test_fault_overrides_session() {
    LedInputs in = running(true, true);
    in.fault = true;
    TEST_ASSERT_EQUAL(LedCode::Fast, led_code(in));
}

// Counts on/off transitions over one second, sampled every ms.
static int edges_per_second(LedCode c) {
    int edges = 0;
    bool prev = led_lit(c, 0);
    for (uint32_t t = 1; t <= 1000; t++) {
        bool now = led_lit(c, t);
        if (now != prev) edges++;
        prev = now;
    }
    return edges;
}

static void test_blink_rates_are_distinct() {
    TEST_ASSERT_EQUAL(0, edges_per_second(LedCode::Off));
    TEST_ASSERT_EQUAL(0, edges_per_second(LedCode::Solid));
    TEST_ASSERT_FALSE(led_lit(LedCode::Off, 123));
    TEST_ASSERT_TRUE(led_lit(LedCode::Solid, 123));
    TEST_ASSERT_EQUAL(10, edges_per_second(LedCode::Fast));    // 5 Hz
    TEST_ASSERT_EQUAL(4, edges_per_second(LedCode::Medium));   // 2 Hz
    TEST_ASSERT_EQUAL(1, edges_per_second(LedCode::Slow));     // 0.5 Hz
}

static void test_blinks_survive_wraparound() {
    // millis() wraps at 2^32; a phase glitch there is fine, but it must keep blinking.
    const uint32_t near = 0xFFFFFFFFu - 500;
    int edges = 0;
    bool prev = led_lit(LedCode::Fast, near);
    for (uint32_t i = 1; i <= 1000; i++) {
        bool now = led_lit(LedCode::Fast, near + i);
        if (now != prev) edges++;
        prev = now;
    }
    TEST_ASSERT_GREATER_OR_EQUAL(9, edges);
}

int main() {
    UNITY_BEGIN();
    RUN_TEST(test_booting_is_off);
    RUN_TEST(test_failed_wins_even_before_setup_done);
    RUN_TEST(test_connection_states);
    RUN_TEST(test_fault_overrides_session);
    RUN_TEST(test_blink_rates_are_distinct);
    RUN_TEST(test_blinks_survive_wraparound);
    return UNITY_END();
}
