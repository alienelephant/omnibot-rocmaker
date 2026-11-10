// Per-bot calibration: motor polarity and trim, found with the bench build
// (pio run -e xiao_bench), whose `c` command prints these lines.
#pragma once

#include "omni_config.h"

inline omni::Config bot_config() {
    omni::Config cfg;
    cfg.invert[0] = false;
    cfg.invert[1] = false;
    cfg.invert[2] = false;
    cfg.trim[0] = 1.00f;
    cfg.trim[1] = 1.00f;
    cfg.trim[2] = 1.00f;
    return cfg;
}
