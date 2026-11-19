#include "led_code.h"

namespace omni {

LedCode led_code(const LedInputs &in) {
    if (in.failed) return LedCode::Fast;
    if (!in.setup_done) return LedCode::Off;
    if (in.fault) return LedCode::Fast;
    if (in.session) return LedCode::Solid;
    if (in.wifi) return LedCode::Medium;
    return LedCode::Slow;
}

bool led_lit(LedCode code, uint32_t now_ms) {
    switch (code) {
        case LedCode::Off: return false;
        case LedCode::Solid: return true;
        case LedCode::Fast: return (now_ms / 100) % 2 == 0;     // 100 on, 100 off
        case LedCode::Medium: return (now_ms / 250) % 2 == 0;   // 250 on, 250 off
        case LedCode::Slow: return (now_ms / 1000) % 2 == 0;    // 1 s on, 1 s off
    }
    return false;
}

}  // namespace omni
