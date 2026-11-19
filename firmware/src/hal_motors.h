// The DRV8833 drivers: PWM on the motor inputs, nSLEEP (SLEEP) and nFAULT (FAULT).
#pragma once

#include "drive_controller.h"

namespace hal {

// Puts the drivers to sleep and sets every motor input low. Call it first in
// setup(), before anything else can take time.
void motors_begin();

// Applies the controller's outputs: wakes or sleeps the drivers and sets each
// motor's PWM. Asleep, every input is low.
void motors_apply(const omni::Outputs &out);

// Puts the drivers to sleep and zeroes the inputs, whatever state they were in.
void motors_off();

// True while nFAULT is low: some driver reports overcurrent, overtemperature
// or undervoltage.
bool motors_fault();

// Bench self-test of the six motor input pins, with the drivers asleep (the
// motors can't move). Each pin in turn is driven high while the others are
// inputs with pull-downs:
//   - the driven pin must read back high (else it's shorted to GND);
//   - no other pin may read high (else the two are bridged);
//   - with nothing driven, no pin may read high (else it's tied to 3.3 V).
// It can't see an open wire: an unconnected pin reads the same as a good one.
// Ends with motors_begin(), so PWM is set up again.
struct PinCheck {
    bool stuck_low[omni::kMotors * 2];   // can't drive high
    bool stuck_high[omni::kMotors * 2];  // reads high when nothing drives it
    int bridged_to[omni::kMotors * 2];   // index of a pin that follows it, or -1
};
// Pin index i: motor i/2, IN1 when i is even, IN2 when odd.
uint8_t motor_pin(int i);
void motors_pin_check(PinCheck *out);

}  // namespace hal
