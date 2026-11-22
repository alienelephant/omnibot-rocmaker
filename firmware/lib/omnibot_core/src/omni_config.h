// Tunables for the drive: geometry, wiring, limits and timing.
// Portable: no Arduino or ESP-IDF headers (docs/ARCHITECTURE.md section 6).
#pragma once

#include <stdint.h>

namespace omni {

constexpr int kMotors = 3;

struct Config {
    // Where each wheel sits, in degrees counter-clockwise from the bot's right
    // (+x); the bot's front is +y. The default is a kiwi drive with two wheels
    // at the front corners and one at the back.
    // 
    //
    //
    //
    //
    //

    float wheel_angle_deg[kMotors] = {30.0f, 150.0f, 270.0f};
    // Motor wiring polarity: true flips a motor's direction.
    bool invert[kMotors] = {false, false, false};
    // Per-motor gain, 0.5..1.0, to make the motors match (set on the bench).
    float trim[kMotors] = {1.0f, 1.0f, 1.0f};

    // Highest duty any motor gets, 0..1. The speed cap.
    float max_duty = 0.8f;
    // Smallest duty that turns a wheel. A non-zero output starts here, so the
    // first part of the stick isn't dead. 0..max_duty.
    float min_duty = 0.0f;
    // Wheel speed contributed by full rotate (w = 1), before normalization.
    float rotate_gain = 0.6f;
    // How much of a turn each wheel does, 0..1. The default turns with the
    // back wheel only (M2): the bot pivots near the front and drifts sideways
    // a little. {1, 1, 1} spins it in place on all three wheels.
    float spin_wheels[kMotors] = {0.0f, 0.0f, 1.0f};

    // Ramps, in full scale per second: 4 means 0 to full in 250 ms.
    float accel_per_s = 4.0f;
    float decel_per_s = 8.0f;

    // No valid DRIVE for this long: ramp to zero (the deadman timer).
    uint32_t deadman_ms = 250;
    // No DRIVE or STOP for this long, and all motors at zero: put the drivers to sleep.
    uint32_t sleep_ms = 1000;
    // After nFAULT, keep the drivers asleep for at least this long.
    uint32_t fault_hold_ms = 500;
    // The status reports a fault for this long after the last one.
    uint32_t fault_report_ms = 2000;
};

// Clamps every field into its valid range, so a bad build-time value or a
// corrupted stored calibration can't exceed the limits.
void sanitize(Config &cfg);

}  // namespace omni
