// XIAO ESP32-S3 pin map (docs/ARCHITECTURE.md section 6.1). Change it here
// only; nothing else names a pin.
//
//   XIAO pin  GPIO  signal          DRV8833 module pin (12-pin board)
//   D0        1     motor 0 IN1     board 1 IN1
//   D1        2     motor 0 IN2     board 1 IN2
//   D3        4     motor 1 IN1     board 1 IN3
//   D4        5     motor 1 IN2     board 1 IN4
//   D8        7     motor 2 IN1     board 2 IN1
//   D9        8     motor 2 IN2     board 2 IN2
//   D7        44    SLEEP (nSLEEP)  both boards, tied together
//   D2        3     FAULT (nFAULT)  both boards, tied together (open-drain)
//   D5, D6, D10     free
//
// Board 2's IN3/IN4 stay unconnected (the DRV8833's inputs have pull-downs)
// or go to GND. The motor inputs must stay low through boot, so they keep off
// D2 (strapping pin GPIO3), D6 (GPIO43, UART0 TX: the boot ROM logs on it) and
// D7 (GPIO44, UART0 RX, may idle high at reset). Those suit FAULT or SLEEP:
// SLEEP high at boot only wakes the drivers while every motor input is low.
// Each motor's two inputs are neighbours on the header.
#pragma once

#include <Arduino.h>

#include "omni_config.h"

namespace pins {

constexpr uint8_t kIn1[omni::kMotors] = {D0, D3, D8};
constexpr uint8_t kIn2[omni::kMotors] = {D1, D4, D9};
constexpr uint8_t kSleep = D7;  // SLEEP, active low: LOW = drivers asleep
constexpr uint8_t kFault = D2;  // FAULT, active low: LOW = a driver faulted
constexpr uint8_t kLed = LED_BUILTIN;  // user LED, GPIO21, active low

constexpr uint32_t kPwmHz = 20000;  // above hearing
constexpr uint8_t kPwmBits = 10;

}  // namespace pins
