// omnibot network configuration. Override any of these in secrets.h
// (git-ignored; copy secrets.h.example), which is read first when it exists.
#pragma once

#if __has_include("secrets.h")
#include "secrets.h"
#endif

// --- Wi-Fi: the bots' network, the Pi's access point (docs/ARCHITECTURE.md
// sections 3.1, 7). Users are on a different network and can't reach the bots.
#ifndef WIFI_SSID
#define WIFI_SSID "omnibot-link"
#endif
#ifndef WIFI_PASSWORD
#define WIFI_PASSWORD "omnibot-demo"
#endif

// --- omnibot-cmd on the Pi: a roclink gateway on UDP
#ifndef GATEWAY_IP
#define GATEWAY_IP 10, 42, 1, 1
#endif
#ifndef GATEWAY_PORT
#define GATEWAY_PORT 3335
#endif
#ifndef GATEWAY_ADDR
#define GATEWAY_ADDR 0xFF01  // omnibot-cmd's roclink address: the bot joins it, not "any gateway"
#endif

// --- roclink identity: omnibot's own net; one node address per bot, never shared
#ifndef ROCLINK_NET
#define ROCLINK_NET 0x4F
#endif
#ifndef ROCLINK_NODE
#error "set ROCLINK_NODE (the bot number, 1-3) in the build environment"
#endif

#ifndef NODE_CHAIN_KEY
// DEMO keys (roclink-rfc: tools/provision.py --demo --net 4F 1 2 3): anyone can
// derive them from the published test-vector master key. For real use, make a
// master with provision.py --new and put each bot's key in secrets.h.
#if ROCLINK_NODE == 0x0001
#define NODE_CHAIN_KEY {0xD1, 0x58, 0xB5, 0xF4, 0xB0, 0x78, 0xCE, 0x56, \
                        0xDA, 0xFB, 0x6F, 0x3D, 0x64, 0xB0, 0x0E, 0xDF}
#elif ROCLINK_NODE == 0x0002
#define NODE_CHAIN_KEY {0xB0, 0x3C, 0xA6, 0xE8, 0x50, 0xAC, 0x81, 0xD8, \
                        0x05, 0x2D, 0xAB, 0xE3, 0x24, 0x3D, 0x0B, 0xF4}
#elif ROCLINK_NODE == 0x0003
#define NODE_CHAIN_KEY {0xD1, 0x10, 0x5E, 0xD1, 0xD0, 0x5B, 0x2F, 0xCB, \
                        0x3D, 0x1D, 0xDD, 0x8D, 0xD4, 0x81, 0x7E, 0x3E}
#else
#error "no demo key for this ROCLINK_NODE: put NODE_CHAIN_KEY in secrets.h (provision.py)"
#endif
#define NODE_KEY_IS_DEMO 1
#endif
