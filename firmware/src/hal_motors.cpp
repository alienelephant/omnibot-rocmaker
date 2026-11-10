#include "hal_motors.h"

#include <Arduino.h>
#include <math.h>

#include "board_pins.h"

namespace hal {

static constexpr uint32_t kFull = (1u << pins::kPwmBits) - 1;  // core 3.x: max value = always high
static bool awake = false;

static void write_motor(int i, float duty) {
    // Slow decay (drive/brake): one input held high, the other PWM'd low for
    // the "on" fraction. Speed is more linear at low duty than with coast.
    // Zero coasts (both low).
    if (!(duty == duty)) duty = 0.0f;  // NaN
    const float m = fminf(fabsf(duty), 1.0f);
    if (m < 1e-4f) {
        ledcWrite(pins::kIn1[i], 0);
        ledcWrite(pins::kIn2[i], 0);
        return;
    }
    const uint32_t low_part = (uint32_t)lroundf((1.0f - m) * kFull);
    if (duty > 0.0f) {
        ledcWrite(pins::kIn1[i], kFull);
        ledcWrite(pins::kIn2[i], low_part);
    } else {
        ledcWrite(pins::kIn1[i], low_part);
        ledcWrite(pins::kIn2[i], kFull);
    }
}

void motors_begin() {
    // Sleep first: some DRV8833 modules pull EEP high on the board.
    pinMode(pins::kSleep, OUTPUT);
    digitalWrite(pins::kSleep, LOW);
    pinMode(pins::kFault, INPUT_PULLUP);
    for (int i = 0; i < omni::kMotors; i++) {
        ledcAttach(pins::kIn1[i], pins::kPwmHz, pins::kPwmBits);
        ledcAttach(pins::kIn2[i], pins::kPwmHz, pins::kPwmBits);
        write_motor(i, 0.0f);
    }
    awake = false;
}

void motors_off() {
    digitalWrite(pins::kSleep, LOW);
    for (int i = 0; i < omni::kMotors; i++) write_motor(i, 0.0f);
    awake = false;
}

void motors_apply(const omni::Outputs &out) {
    if (!out.awake) {
        if (awake) digitalWrite(pins::kSleep, LOW);  // sleep before touching the inputs
        for (int i = 0; i < omni::kMotors; i++) write_motor(i, 0.0f);
        awake = false;
        return;
    }
    for (int i = 0; i < omni::kMotors; i++) write_motor(i, out.duty[i]);
    if (!awake) digitalWrite(pins::kSleep, HIGH);  // inputs set, then wake (tWAKE ~1 ms)
    awake = true;
}

bool motors_fault() { return digitalRead(pins::kFault) == LOW; }

}  // namespace hal
