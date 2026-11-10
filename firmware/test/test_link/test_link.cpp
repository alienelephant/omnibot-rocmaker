// Host tests for the link policy: pio test -e native
#include <unity.h>

#include "link_policy.h"

using namespace omni;

void setUp() {}
void tearDown() {}

// Polls every ms in [from, to] and returns the first action that isn't None
// (with *at its time), or None.
static LinkAction next_action(LinkPolicy &p, uint32_t from, uint32_t to, uint32_t *at) {
    for (uint32_t t = from; t <= to; t++) {
        LinkAction a = p.poll(t);
        if (a != LinkAction::None) {
            if (at) *at = t;
            return a;
        }
    }
    return LinkAction::None;
}

static void test_nothing_until_network() {
    LinkPolicy p;
    TEST_ASSERT_EQUAL(LinkAction::None, next_action(p, 0, 5000, nullptr));
    TEST_ASSERT_EQUAL(LinkPhase::Offline, p.phase());
    p.on_network(true, 5000);
    uint32_t at = 0;
    TEST_ASSERT_EQUAL(LinkAction::NewJoin, next_action(p, 5000, 5000, &at));
    TEST_ASSERT_EQUAL(LinkPhase::Joining, p.phase());
}

static void test_resend_then_backoff_doubling_to_cap() {
    LinkTiming t;  // wait 300, 2 tries, backoff 1000..8000
    LinkPolicy p(t);
    p.on_network(true, 0);
    uint32_t at = 0;
    TEST_ASSERT_EQUAL(LinkAction::NewJoin, next_action(p, 0, 0, &at));
    TEST_ASSERT_EQUAL(LinkAction::ResendJoin, next_action(p, 1, 1000, &at));
    TEST_ASSERT_EQUAL_UINT32(300, at);
    // No answer by 600: back off 1 s, then a new JOIN_REQ.
    TEST_ASSERT_EQUAL(LinkAction::NewJoin, next_action(p, 301, 5000, &at));
    TEST_ASSERT_EQUAL_UINT32(1600, at);
    TEST_ASSERT_EQUAL_UINT32(1000, p.backoff_ms());
    uint32_t expect[] = {2000, 4000, 8000, 8000};
    uint32_t from = at + 1;
    for (uint32_t b : expect) {
        TEST_ASSERT_EQUAL(LinkAction::ResendJoin, next_action(p, from, from + 1000, &at));
        TEST_ASSERT_EQUAL(LinkAction::NewJoin, next_action(p, at + 1, at + 20000, &at));
        TEST_ASSERT_EQUAL_UINT32(b, p.backoff_ms());
        from = at + 1;
    }
}

static void test_joined_sends_status_at_once_then_by_activity() {
    LinkPolicy p;
    p.on_network(true, 0);
    p.poll(0);  // NewJoin
    p.on_joined(100, 86400);
    TEST_ASSERT_TRUE(p.in_session());
    uint32_t at = 0;
    TEST_ASSERT_EQUAL(LinkAction::Status, next_action(p, 100, 100, &at));
    // Idle: once a second. Keep the session alive with gateway frames.
    p.on_gateway_frame(900);
    TEST_ASSERT_EQUAL(LinkAction::Status, next_action(p, 101, 3000, &at));
    TEST_ASSERT_EQUAL_UINT32(1100, at);
    p.set_active(true);
    p.on_gateway_frame(1200);
    TEST_ASSERT_EQUAL(LinkAction::Status, next_action(p, 1101, 3000, &at));
    TEST_ASSERT_EQUAL_UINT32(2100, at);  // the idle interval set at 1100 still runs out first
    p.on_gateway_frame(2200);
    TEST_ASSERT_EQUAL(LinkAction::Status, next_action(p, 2101, 3000, &at));
    TEST_ASSERT_EQUAL_UINT32(2300, at);  // then 200 ms while moving
}

static void test_probe_when_quiet_and_dead_after() {
    LinkPolicy p;
    p.on_network(true, 0);
    p.poll(0);
    p.on_joined(0, 86400);
    uint32_t at = 0;
    TEST_ASSERT_EQUAL(LinkAction::Status, next_action(p, 0, 0, &at));
    // Nothing from the gateway: the STATUS at 1000 asks for an ACK.
    TEST_ASSERT_EQUAL(LinkAction::StatusAck, next_action(p, 1, 1500, &at));
    TEST_ASSERT_EQUAL_UINT32(1000, at);
    TEST_ASSERT_EQUAL(LinkAction::StatusAck, next_action(p, 1001, 2500, &at));
    TEST_ASSERT_EQUAL(LinkAction::StatusAck, next_action(p, 2001, 3400, &at));
    // Still nothing by 3500: the session is gone.
    TEST_ASSERT_EQUAL(LinkAction::EndSession, next_action(p, 3001, 4000, &at));
    TEST_ASSERT_EQUAL_UINT32(3500, at);
    TEST_ASSERT_FALSE(p.in_session());
    TEST_ASSERT_EQUAL(LinkAction::NewJoin, next_action(p, 3500, 3500, &at));
}

static void test_answer_keeps_session() {
    LinkPolicy p;
    p.on_network(true, 0);
    p.poll(0);
    p.on_joined(0, 86400);
    for (uint32_t t = 0; t < 20000; t++) {
        if (t % 500 == 0) p.on_gateway_frame(t);
        TEST_ASSERT_NOT_EQUAL(LinkAction::EndSession, p.poll(t));
        TEST_ASSERT_NOT_EQUAL(LinkAction::StatusAck, p.poll(t));
    }
    TEST_ASSERT_TRUE(p.in_session());
}

static void test_rejoin_at_90_percent_of_lifetime() {
    LinkPolicy p;
    p.on_network(true, 0);
    p.poll(0);
    p.on_joined(0, 60);  // the shortest lifetime: re-join at 54 s
    for (uint32_t t = 0; t < 53999; t += 100) {
        p.on_gateway_frame(t);
        TEST_ASSERT_NOT_EQUAL(LinkAction::EndSession, p.poll(t));
    }
    p.on_gateway_frame(54000);
    TEST_ASSERT_EQUAL(LinkAction::EndSession, p.poll(54000));
}

static void test_network_drop() {
    LinkPolicy p;
    p.on_network(true, 0);
    p.poll(0);
    p.on_joined(0, 86400);
    p.poll(0);  // Status
    p.on_network(false, 100);
    uint32_t at = 0;
    // Nothing is sent while it's down, and a long drop ends the session.
    TEST_ASSERT_EQUAL(LinkAction::EndSession, next_action(p, 101, 5000, &at));
    TEST_ASSERT_EQUAL_UINT32(3500, at);
    TEST_ASSERT_EQUAL(LinkAction::None, next_action(p, 3501, 9000, nullptr));
    p.on_network(true, 9000);
    TEST_ASSERT_EQUAL(LinkAction::NewJoin, next_action(p, 9000, 9000, &at));
}

static void test_short_drop_keeps_session() {
    LinkPolicy p;
    p.on_network(true, 0);
    p.poll(0);
    p.on_joined(0, 86400);
    p.poll(0);
    p.on_network(false, 100);
    TEST_ASSERT_EQUAL(LinkAction::None, next_action(p, 101, 2000, nullptr));
    p.on_network(true, 2000);
    p.on_gateway_frame(2050);
    uint32_t at = 0;
    TEST_ASSERT_EQUAL(LinkAction::Status, next_action(p, 2000, 3000, &at));
    TEST_ASSERT_TRUE(p.in_session());
}

static void test_wraparound() {
    LinkPolicy p;
    const uint32_t t0 = 0xFFFFF000u;
    p.on_network(true, t0);
    p.poll(t0);
    p.on_joined(t0, 86400);
    p.poll(t0);
    p.on_gateway_frame(t0 + 3000);  // wraps past 0
    TEST_ASSERT_NOT_EQUAL(LinkAction::EndSession, p.poll(t0 + 3600));
    TEST_ASSERT_TRUE(p.in_session());
}

int main() {
    UNITY_BEGIN();
    RUN_TEST(test_nothing_until_network);
    RUN_TEST(test_resend_then_backoff_doubling_to_cap);
    RUN_TEST(test_joined_sends_status_at_once_then_by_activity);
    RUN_TEST(test_probe_when_quiet_and_dead_after);
    RUN_TEST(test_answer_keeps_session);
    RUN_TEST(test_rejoin_at_90_percent_of_lifetime);
    RUN_TEST(test_network_drop);
    RUN_TEST(test_short_drop_keeps_session);
    RUN_TEST(test_wraparound);
    return UNITY_END();
}
