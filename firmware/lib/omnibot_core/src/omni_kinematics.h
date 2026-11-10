// Kiwi-drive mixing: a body velocity to three wheel speeds.
#pragma once

#include "omni_config.h"

namespace omni {

// Body velocity, each component -1..1:
//   vx  sideways, + is right
//   vy  forward,  + is the bot's front
//   w   rotation, + is clockwise (turn right), as the rotate control reads
struct Twist {
    float vx;
    float vy;
    float w;
};

// Mixes `t` into wheel speeds in -1..1. A positive wheel speed pushes the bot
// counter-clockwise around its centre; Config::invert maps that to each motor's
// wiring. When any wheel would exceed 1, all are scaled down together, so the
// direction of travel is kept and only the speed drops.
void mix(const Config &cfg, const Twist &t, float wheel[kMotors]);

// Clamps each component to -1..1 and replaces NaN with 0.
Twist clamp_twist(const Twist &t);

}  // namespace omni
