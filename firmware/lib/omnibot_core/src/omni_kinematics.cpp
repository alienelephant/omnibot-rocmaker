#include "omni_kinematics.h"

#include <math.h>

namespace omni {

static float clampf(float v, float lo, float hi) {
    if (!(v == v)) return 0.0f;  // NaN
    return v < lo ? lo : (v > hi ? hi : v);
}

void sanitize(Config &cfg) {
    for (int i = 0; i < kMotors; i++) {
        cfg.wheel_angle_deg[i] = clampf(cfg.wheel_angle_deg[i], -360.0f, 360.0f);
        cfg.trim[i] = clampf(cfg.trim[i], 0.5f, 1.0f);
        cfg.spin_wheels[i] = clampf(cfg.spin_wheels[i], 0.0f, 1.0f);
    }
    cfg.max_duty = clampf(cfg.max_duty, 0.0f, 1.0f);
    cfg.min_duty = clampf(cfg.min_duty, 0.0f, cfg.max_duty);
    cfg.rotate_gain = clampf(cfg.rotate_gain, 0.0f, 1.0f);
    cfg.accel_per_s = clampf(cfg.accel_per_s, 0.5f, 50.0f);
    cfg.decel_per_s = clampf(cfg.decel_per_s, 0.5f, 50.0f);
    if (cfg.deadman_ms < 50) cfg.deadman_ms = 50;
    if (cfg.deadman_ms > 1000) cfg.deadman_ms = 1000;
    if (cfg.sleep_ms < cfg.deadman_ms) cfg.sleep_ms = cfg.deadman_ms;
    if (cfg.sleep_ms > 10000) cfg.sleep_ms = 10000;
    if (cfg.fault_hold_ms < 100) cfg.fault_hold_ms = 100;
    if (cfg.fault_hold_ms > 10000) cfg.fault_hold_ms = 10000;
}

Twist clamp_twist(const Twist &t) {
    return Twist{clampf(t.vx, -1.0f, 1.0f), clampf(t.vy, -1.0f, 1.0f), clampf(t.w, -1.0f, 1.0f)};
}

void mix(const Config &cfg, const Twist &in, float wheel[kMotors]) {
    const Twist t = clamp_twist(in);
    // Each wheel drives along the tangent at its position, (-sin a, cos a),
    // and a counter-clockwise spin adds to the wheels in spin_wheels (all
    // equally would spin in place; the default is the back wheel only).
    // Clockwise is positive on the control, so it is subtracted.
    const float spin_ccw = -t.w * cfg.rotate_gain;
    float peak = 0.0f;
    for (int i = 0; i < kMotors; i++) {
        const float a = cfg.wheel_angle_deg[i] * (float)M_PI / 180.0f;
        wheel[i] = -sinf(a) * t.vx + cosf(a) * t.vy + spin_ccw * cfg.spin_wheels[i];
        const float m = fabsf(wheel[i]);
        if (m > peak) peak = m;
    }
    if (peak > 1.0f) {
        for (int i = 0; i < kMotors; i++) wheel[i] /= peak;
    }
    for (int i = 0; i < kMotors; i++) {
        if (fabsf(wheel[i]) < 1e-4f) wheel[i] = 0.0f;  // no -0 or float noise near zero
    }
}

}  // namespace omni
