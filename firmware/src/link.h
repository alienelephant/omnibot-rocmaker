// The bot's link to omnibot-cmd: Wi-Fi, UDP, and a session-mode,
// always-listening roclink node (docs/ARCHITECTURE.md section 5). The timing
// decisions are omni::LinkPolicy's (lib/omnibot_core, host-tested); this is
// the Arduino side that carries them out.
//
// Everything runs from loop(): no blocking waits. The motors never depend on
// it: the control task keeps ticking, and the deadman timer stops the bot when
// commands stop arriving.
#pragma once

#include <stddef.h>
#include <stdint.h>

#include "omni_messages.h"

namespace botlink {

struct Callbacks {
    // A valid, authenticated DRIVE, STOP or SELFTEST from the session's gateway.
    void (*on_command)(const omni::msg::Command &cmd);
    // A session started (true: motors may be authorized) or ended (false).
    void (*on_session)(bool up);
    // Writes a STATUS payload; returns its length (0 = don't send).
    size_t (*build_status)(int8_t rssi, uint8_t *out, size_t cap);
    // The bot is moving: STATUS at the faster rate.
    bool (*is_active)();
    // Writes a TEST_REPORT payload to send after this STATUS; 0 = none.
    size_t (*build_report)(uint8_t *out, size_t cap);
};

// Restores the key and counters from NVS, sets up roclink, starts Wi-Fi.
// False (logged) if security can't start: the bot must then stay still.
bool begin(const Callbacks &cb);

// Call every loop.
void loop();

// Safe to call from any task (they read copies loop() keeps up to date).
bool in_session();
bool wifi_up();
// Setup or persistence failed; the link has stopped for good (until reset).
bool halted();

struct Stats {
    uint32_t joins;      // JOIN_REQs built (each a new chain counter)
    uint32_t sessions;   // sessions started
    uint32_t sent;       // frames sent
    uint32_t commands;   // valid DRIVE/STOP/SELFTEST delivered
    uint32_t invalid;    // authentic downlink that isn't an allowed command
    uint32_t refused;    // frames that failed to open (forged, replayed, stale binding, ...)
};
const Stats &stats();

}  // namespace botlink
