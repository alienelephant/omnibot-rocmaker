// XIAO ESP32-S3 pin map (docs/ARCHITECTURE.md section 6.1). Change it here
// only; nothing else names a pin.
//
//   XIAO pin  GPIO  signal
//   D0        1     motor 0 IN1   board 1 AIN1
//   D1        2     motor 0 IN2   board 1 AIN2
//   D3        4     motor 1 IN1   board 1 BIN1
//   D4        5     motor 1 IN2   board 1 BIN2
//   D5        6     motor 2 IN1   board 2 AIN1
//   D8        7     motor 2 IN2   board 2 AIN2
//   D9        8     EEP (nSLEEP)  both boards, tied together
//   D2        3     ULT (nFAULT)  both boards, tied together (open-drain)
//   D6, D7, D10     free (D6/D7 are UART TX/RX)
//
// Board 2's BIN1/BIN2 stay unconnected (the DRV8833's inputs have pull-downs)
// or go to GND. D2 is the strapping pin GPIO3, so it carries an input (ULT),
// never a motor input: the motor inputs must stay low through boot.
#pragma once

#include <Arduino.h>

#include "omni_config.h"

namespace pins {

constexpr uint8_t kIn1[omni::kMotors] = {D0, D3, D5};
constexpr uint8_t kIn2[omni::kMotors] = {D1, D4, D8};
constexpr uint8_t kSleep = D9;  // EEP, active low: LOW = drivers asleep
constexpr uint8_t kFault = D2;  // ULT, active low: LOW = a driver faulted
constexpr uint8_t kLed = LED_BUILTIN;  // user LED, GPIO21, active low

constexpr uint32_t kPwmHz = 20000;  // above hearing
constexpr uint8_t kPwmBits = 10;

}  // namespace pins
