#include "omni_messages.h"

namespace omni {
namespace msg {

static bool axis_ok(int8_t v) { return v >= -100 && v <= 100; }

Command decode(uint8_t schema, const uint8_t *p, size_t len) {
    Command c{Kind::Invalid, Twist{0, 0, 0}, 0, -1};
    if (p == nullptr && len != 0) return c;

    if (schema == kSchemaDrive && len == kDriveLen) {
        const int8_t vx = (int8_t)p[0], vy = (int8_t)p[1], w = (int8_t)p[2];
        const uint8_t flags = p[3];
        if (!axis_ok(vx) || !axis_ok(vy) || !axis_ok(w)) return c;
        if (flags & (uint8_t)~kDriveFlagsKnown) return c;
        if (flags & kDriveFlagEstop) {
            c.kind = Kind::Stop;
            c.reason = 0xFF;
            return c;
        }
        c.kind = Kind::Drive;
        c.twist = Twist{vx / 100.0f, vy / 100.0f, w / 100.0f};
        return c;
    }
    if (schema == kSchemaStop && len == kStopLen) {
        c.kind = Kind::Stop;
        c.reason = p[0];
        return c;
    }
    if (schema == kSchemaSelfTest && len == kSelfTestLen && p[0] == kSelfTestMotors) {
        c.kind = Kind::SelfTest;
        c.test_step = -1;
        return c;
    }
    if (schema == kSchemaSelfTest && len == kSelfTestWheelLen && p[0] == kSelfTestWheel &&
        p[1] < kTestSteps) {
        c.kind = Kind::SelfTest;
        c.test_step = (int8_t)p[1];
        return c;
    }
    return c;
}

size_t encode_status(const Status &s, uint8_t *out, size_t cap) {
    if (out == nullptr || cap < kStatusLen) return 0;
    out[0] = kStatusVersion;
    out[1] = (uint8_t)s.state;
    out[2] = (uint8_t)s.rssi;
    out[3] = s.cmd_age_ms;
    out[4] = s.faults;
    for (int i = 0; i < kMotors; i++) out[5 + i] = (uint8_t)s.duty[i];
    return kStatusLen;
}

size_t encode_test_report(const TestReport &r, uint8_t *out, size_t cap) {
    if (out == nullptr || cap < kTestReportLen) return 0;
    out[0] = kTestReportVersion;
    out[1] = r.run;
    out[2] = (uint8_t)r.result;
    out[3] = r.detail;
    return kTestReportLen;
}

}  // namespace msg
}  // namespace omni
