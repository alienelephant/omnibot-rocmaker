// The omnibot application messages, carried in roclink DATA frames
// (docs/ARCHITECTURE.md section 5.4). This file and omnibot-proto (Rust) must
// agree byte for byte.
//
// The allow-list lives here: decode() accepts exactly these schemas at
// exactly these lengths, with every field in range, and nothing else.
#pragma once

#include <stddef.h>
#include <stdint.h>

#include "drive_controller.h"

namespace omni {
namespace msg {

// roclink application schemas, on omnibot's own roclink net.
constexpr uint8_t kSchemaDrive = 0x20;   // down: cmd -> bot
constexpr uint8_t kSchemaStop = 0x21;    // down: cmd -> bot
constexpr uint8_t kSchemaStatus = 0x22;  // up:   bot -> cmd

// DRIVE: vx:i8 vy:i8 w:i8 flags:u8. Each axis -100..100.
constexpr size_t kDriveLen = 4;
constexpr uint8_t kDriveFlagEstop = 0x01;
constexpr uint8_t kDriveFlagsKnown = kDriveFlagEstop;

// STOP: reason:u8.
constexpr size_t kStopLen = 1;
enum class StopReason : uint8_t { Unspecified = 0, LeaseEnded = 1, Operator = 2, Shutdown = 3 };

// STATUS: version:u8 state:u8 rssi:i8 cmd_age_ms:u8 faults:u8 duty[3]:i8.
constexpr size_t kStatusLen = 8;
constexpr uint8_t kStatusVersion = 1;
constexpr uint8_t kFaultDriver = 0x01;  // a DRV8833 reported a fault (nFAULT)

enum class Kind { Invalid, Drive, Stop };

struct Command {
    Kind kind;
    Twist twist;     // Kind::Drive: each component -1..1
    uint8_t reason;  // Kind::Stop: a StopReason, or 0xFF for a DRIVE with estop
};

// Decodes one downlink payload. Anything that isn't an exact, in-range DRIVE
// or STOP is Kind::Invalid and must be dropped. A STOP is accepted with any
// reason byte: stopping is always safe. A DRIVE with estop set decodes as a STOP.
Command decode(uint8_t schema, const uint8_t *payload, size_t len);

struct Status {
    State state;
    int8_t rssi;         // dBm
    uint8_t cmd_age_ms;  // 255 = none, or 255 ms and more
    uint8_t faults;      // kFault* bits
    int8_t duty[kMotors];
};

// Writes a STATUS payload. Returns kStatusLen, or 0 if `cap` is too small.
size_t encode_status(const Status &s, uint8_t *out, size_t cap);

}  // namespace msg
}  // namespace omni
