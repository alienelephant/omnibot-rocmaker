// The user LED's diagnostic codes: what the bot is doing, readable without USB.
//
//   fast blink (5 Hz)     error: setup failed (until reset), or a DRV8833
//                         fault (until fault_report_ms after it clears)
//   off                   booting
//   slow blink (0.5 Hz)   setup done, not on Wi-Fi
//   medium blink (2 Hz)   on Wi-Fi, no session: joining omnibot-cmd
//   solid                 session up: the web app is in control
//
// The first that applies wins, in that order. Portable and clock-free like the
// rest of the core: the firmware passes the facts and the time.
#pragma once

#include <stdint.h>

namespace omni {

enum class LedCode : uint8_t { Off, Solid, Slow, Medium, Fast };

struct LedInputs {
    bool failed = false;      // setup or persistence failed: the bot is halted
    bool setup_done = false;  // setup() finished
    bool fault = false;       // a DRV8833 fault, now or recently
    bool wifi = false;        // on the bots' Wi-Fi, UDP open
    bool session = false;     // a roclink session with omnibot-cmd
};

LedCode led_code(const LedInputs &in);

// Whether the LED is lit for `code` at `now_ms` (blinks are 50% duty).
bool led_lit(LedCode code, uint32_t now_ms);

}  // namespace omni
