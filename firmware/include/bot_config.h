// Per-bot calibration. Polarity: the staging build's motor test runs each motor
// "forward", which should turn the bot counter-clockwise seen from above; set
// invert[] for any motor that turns it clockwise. Trim: lower the faster
// side's trim until the bot drives straight.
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
