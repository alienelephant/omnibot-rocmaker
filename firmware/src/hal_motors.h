// The DRV8833 drivers: PWM on the motor inputs, nSLEEP (EEP) and nFAULT (ULT).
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

}  // namespace hal
