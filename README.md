# omnibot

Three small omnidirectional robots that guests drive from their phones' browsers. There's no app to install and no internet.

Each robot is a kiwi drive: three N20 gear motors on omni wheels, run by two DRV8833 drivers from a Seeed XIAO ESP32-S3. A Raspberry Pi hosts the web app (`omnibot-web`, Rust). A user gets a one-time code for a bot, then drives it with a joystick on the web page. The web app hands the joystick moves to a command service (`omnibot-cmd`, Rust), which sends them to the bot over [roclink](../rocbotnet/protocol/roclink-rfc): encrypted, authenticated UDP in session mode.

Users and bots are on **separate networks**, and the Pi forwards nothing between them, so a user can't reach a bot except through the two services. Commands are an allow-list (drive, stop), clamped at every hop, and the firmware stops the bot by itself if commands stop arriving.

### Networks

```mermaid
flowchart TB
    subgraph USERS["Users' network: Wi-Fi jv_testing, WPA3-SAE"]
        phone["Phones and tablets<br/>(browser)"]
        router["Users' router<br/>SSID jv_testing, WPA3-SAE<br/>DHCP, DNS"]
    end

    subgraph PI["Raspberry Pi"]
        eth0(["eth0<br/>reserved address"])
        web["omnibot-web<br/>TCP 80"]
        ssh["SSH, TCP 22<br/>key only"]
        mdns["Avahi, mDNS<br/>UDP 5353"]
        beszel["Beszel agent<br/>TCP 45876, the hub only<br/>(optional)"]
        op["Operator page<br/>127.0.0.1:8081"]
        sock[["Unix socket<br/>/run/omnibot/cmd.sock"]]
        cmd["omnibot-cmd<br/>UDP 3335"]
        dhcp["dnsmasq<br/>DHCP only, UDP 67"]
        wlan0(["wlan0: the Pi's AP<br/>SSID omnibot-link<br/>WPA2-PSK, 2.4 GHz ch 6<br/>10.42.1.1"])
    end

    subgraph BOTS["Bots' network: Wi-Fi omnibot-link, WPA2-PSK"]
        direction LR
        bot1["bot 1"]
        bot2["bot 2"]
        bot3["bot 3"]
    end

    phone -- "Wi-Fi jv_testing" --> router
    router -- "Ethernet" --> eth0
    eth0 -- "HTTP + WebSocket" --> web
    eth0 -- "SSH" --> ssh
    eth0 -- "name.local" --> mdns
    ssh -. "ssh -L tunnel" .-> op
    web -- "fixed 8-byte messages,<br/>peer uid checked" --> sock
    sock --> cmd
    cmd -- "roclink session" --> wlan0
    dhcp -- "addresses for the bots" --> wlan0
    wlan0 -- "roclink, UDP 3335" --- bot1
    wlan0 -- "roclink, UDP 3335" --- bot2
    wlan0 -- "roclink, UDP 3335" --- bot3

    eth0 -- "UDP 3335: dropped" --x cmd
    wlan0 -- "HTTP, DNS, SSH: dropped" --x web
    eth0 -- "the roclink hub" --> beszel

    linkStyle 13,14 stroke:#d33,stroke-width:2px,stroke-dasharray:4
```

| Network | Wi-Fi name (SSID) | Security | Served by | Who knows the passphrase |
|---|---|---|---|---|
| Users' | `jv_testing` | WPA3-SAE | the users' router; the Pi joins it by Ethernet (`eth0`) | users (on the sign) |
| Bots' | `omnibot-link` | WPA2-PSK, client isolation | the Pi's built-in radio (`wlan0`), 2.4 GHz channel 6 | only the bots (`secrets.h`) and the Pi (`vault_ap_passphrase`) |

The bots' network uses WPA2 because the Pi's built-in radio can't run WPA3 as an access point. WPA2 is enough here: no user knows that passphrase, and roclink encrypts and authenticates the bot traffic anyway. For WPA3 there too, add a USB adapter with an mt76 driver (see [pi/README.md](pi/README.md#what-you-need)).

| From | Can reach on the Pi | Can't reach |
|---|---|---|
| The users' network (`eth0`) | `omnibot-web` (TCP 80), SSH (key only, optionally limited to `omnibot_admin_sources`), mDNS, ping; the Beszel agent (TCP 45876) from the roclink hub (`192.168.8.134`) only | `omnibot-cmd`, the operator page, the bots' network |
| The bots' network (`wlan0`) | `omnibot-cmd` (UDP 3335, listed MACs only), DHCP, ping | the web app, DNS, SSH, the operator page, the users' network |
| Only on the Pi itself | the operator page (`127.0.0.1:8081`, through an SSH tunnel), the Unix socket (`botweb` only) | |

The Pi forwards nothing between the two networks. Bots can't reach each other either: the access point isolates its clients.

| Part | Where | Reference |
|---|---|---|
| Robot firmware (C++, PlatformIO) | [`firmware/`](firmware/) | [ARCHITECTURE §5–6](docs/ARCHITECTURE.md#5-link-3-command-service--robot-roclink) |
| Web app and command service (Rust) | [`webapp/`](webapp/) | [ARCHITECTURE §3–4](docs/ARCHITECTURE.md#3-link-1-browser--web-app) |
| Raspberry Pi setup (Ansible) | [`pi/`](pi/) | [pi/README.md](pi/README.md) (the runbook) |
| Design and threat model | [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | the original brief: [docs/REQUIREMENTS.md](docs/REQUIREMENTS.md) |

## Bill of materials

**Per robot** (×3 for the full set):

| Qty | Part | Notes |
|---|---|---|
| 1 | Seeed Studio XIAO ESP32-S3 | the controller; 2.4 GHz Wi-Fi |
| 2 | DRV8833 dual H-bridge module, 12 pins (`SLEEP`, `OUT1`–`OUT4`, `FAULT`; `IN1`–`IN4`, `VCC`, `GND`) | board 1 drives motors 0 and 1; board 2 drives motor 2 on one channel |
| 3 | N20 micro gear motor | voltage and gear ratio: **to choose** (match the battery) |
| 3 | Omni wheel for N20 (3 mm D-shaft) | |
| 1 | Battery, and a 5 V regulator for the XIAO | **to choose**: motor supply within the N20 rating and the DRV8833's 2.7–10.8 V |
| 1 | 10 kΩ resistor (optional) | pull-down on `SLEEP`, so the drivers stay asleep before the firmware runs |
| — | Chassis, hookup wire, headers | |

**The Pi and the networks** (one set):

| Qty | Part | Notes |
|---|---|---|
| 1 | Raspberry Pi 3 (B or B+) | runs both services and the bots' access point |
| 1 | microSD card, 16 GB or more | 64-bit Raspberry Pi OS Lite, Bookworm or later |
| 1 | 5 V 2.5 A micro-USB supply | |
| 1 | Wi-Fi router for the users | the Pi on a LAN port, with a reserved address |
| 1 | Ethernet cable | Pi ↔ router |
| 0–1 | USB Wi-Fi adapter, mt76 driver (MT7612U, MT7921AU) | optional: WPA3 on the bots' network instead of the built-in radio's WPA2 |

## Pin assignments

The XIAO ESP32-S3 uses 8 of its 11 GPIOs. The map lives in one file, [`firmware/include/board_pins.h`](firmware/include/board_pins.h); change it there only.

| XIAO pin | GPIO | Signal | Connects to |
|---|---|---|---|
| D0 | 1 | motor 0 IN1 | board 1 `IN1` |
| D1 | 2 | motor 0 IN2 | board 1 `IN2` |
| D3 | 4 | motor 1 IN1 | board 1 `IN3` |
| D4 | 5 | motor 1 IN2 | board 1 `IN4` |
| D8 | 7 | motor 2 IN1 | board 2 `IN1` |
| D9 | 8 | motor 2 IN2 | board 2 `IN2` |
| D7 | 44 | nSLEEP: low = drivers asleep | `SLEEP` on both boards, tied together |
| D2 | 3 | nFAULT: low = a driver faulted (internal pull-up) | `FAULT` on both boards, tied together (open-drain) |
| D5, D6, D10 | 6, 43, 9 | free | |
| LED | 21 | user LED: the blink codes below | on the board |

- **Motor PWM:** 20 kHz, 10-bit, on both inputs of each motor.
- **Motor inputs stay low through boot**, so they keep off D2 (GPIO3, a strapping pin), D6 (GPIO43, UART0 TX: the boot ROM logs on it) and D7 (GPIO44, UART0 RX, may idle high at reset). D2 carries the fault input and D7 the sleep line instead: if D7 wakes the drivers during boot, every motor input is low, so the motors just coast.
- **Each motor's two inputs are neighbours on the header** (D0/D1, D3/D4, D8/D9), so each motor's pair of wires runs to the module together.
- **Unused inputs:** board 2's `IN3`/`IN4` stay unconnected (they have internal pull-downs) or go to GND.
- **LED blink codes** (the networked build; the first that applies wins; [`led_code.h`](firmware/lib/omnibot_core/src/led_code.h)):

  | LED | Meaning | What to do |
  |---|---|---|
  | fast blink (5 per second) | error: setup failed (until reset), or a motor driver fault (clears 2 s after the fault ends) | steady: connect USB and read the `[link] FATAL` line; only while driving: a stalled wheel or a short |
  | off | booting (the first ~2 s after power-on) | still off after that: no power, or the firmware didn't start |
  | slow blink (1 s on, 1 s off) | setup done, not on Wi-Fi | check that the Pi's access point is up and that `WIFI_SSID`/`WIFI_PASSWORD` match it |
  | medium blink (2 per second) | on Wi-Fi, no session: joining omnibot-cmd | check that omnibot-cmd is running and the bot's key matches the Pi's |
  | solid | connected: session up, the web app is in control | |

  The `staging` build has its own: solid while testing the motors or receiving an update, fast blink if the motor test failed, medium blink while joining Wi-Fi, slow blink when ready for an update.
- **Polarity:** if a wheel turns the wrong way, flip it in software (`invert[]` in [`bot_config.h`](firmware/include/bot_config.h): the staging build's motor test shows which) rather than rewiring.

### Staging: a new board's first firmware

A new board gets the `staging` build over USB, once. It needs no keys, only the bots' Wi-Fi from `secrets.h`. Every boot it:

1. **tests the motors**, 3 s after power-up (the wheels turn). First a pin self-test with the drivers asleep: each motor pin must drive high, with no short to GND, 3.3 V or another pin; a short stops the test before anything spins. Then each motor forward and reverse for 1 s, naming the wheel to watch. The pin test can't see an open wire, so a wheel that doesn't turn after a pass means an open `IN` or `OUT` wire, or that module's `GND`, `VCC` or `SLEEP`. Forward should turn the bot counter-clockwise seen from above; a motor that turns it clockwise needs `invert[]` set.
2. **joins the bots' Wi-Fi** as `omnibot-staging-XXXXXX` and waits for its bot firmware, which `tools/ota_push.py bot1` (or `bot2`, `bot3`) builds, signs and sends through the Pi. The board accepts only images signed with the update key, then reboots into the bot firmware. A bot build has no update endpoint: back to staging is over USB. Setting up another machine to build and push, every option, and what each failure means: [`firmware/tools/README.md`](firmware/tools/README.md).

The USB console only logs (no commands). Over the tunnel, `GET /` on the board shows its status and test results.

**The update key** is an ECDSA P-256 pair made once with `firmware/tools/ota_sign.py keygen`. The private half stays on the machine that builds (`~/.config/omnibot/ota_signing_key.pem`, or `$OMNIBOT_OTA_KEY`): keep a backup, never put it on the Pi or in git. The public half is [`firmware/include/ota_public_key.h`](firmware/include/ota_public_key.h). A new key means reflashing every staging board over USB.

## Pin diagrams

### Seeed XIAO ESP32-S3 (top view, USB at the top)

```
                    ┌────[ USB-C ]────┐
  motor 0 IN1   D0  │ ●             ● │ 5V    ◄── 5 V regulator
  motor 0 IN2   D1  │ ●             ● │ GND   ─── common ground
  FAULT         D2  │ ●             ● │ 3V3      (not used)
  motor 1 IN1   D3  │ ●             ● │ D10      free
  motor 1 IN2   D4  │ ●             ● │ D9    ──► motor 2 IN2
  free          D5  │ ●             ● │ D8    ──► motor 2 IN1
  free          D6  │ ●             ● │ D7    ──► SLEEP
                    └─────────────────┘
```

### DRV8833 modules

The 12-pin module, drawn in its physical pin order (top view, as in [Last Minute Engineers' pinout](https://lastminuteengineers.com/drv8833-arduino-tutorial/)). Channel A is `IN1`/`IN2` → `OUT1`/`OUT2`; channel B is `IN3`/`IN4` → `OUT3`/`OUT4`. `SLEEP` is the chip's nSLEEP and `FAULT` its nFAULT, both active low.

- **`VCC` is the motor supply** (2.7–10.8 V, from the battery), not a logic supply: never connect it to the XIAO's 3V3 or 5V. The DRV8833 makes its own logic supply from it, so it takes the XIAO's 3.3 V signals directly.
- Other makers' modules use other names (`AIN1`/`BIN1`, `AOUT1`, `EEP`/`ULT`, `VM`) and another pin order, so wire by the silkscreen, not by position.

```
                   board 1 (motors 0 and 1)
                 ┌────────────────────┐
  XIAO D7 ──►   1│ SLEEP          IN4 │12   ◄── XIAO D4
  motor 0 ◄──   2│ OUT1           IN3 │11   ◄── XIAO D3
  motor 0 ◄──   3│ OUT2           GND │10   ─── common ground
  motor 1 ◄──   4│ OUT3           VCC │9    ◄── battery +
  motor 1 ◄──   5│ OUT4           IN2 │8    ◄── XIAO D1
  XIAO D2 ◄──   6│ FAULT          IN1 │7    ◄── XIAO D0
                 └────────────────────┘

                   board 2 (motor 2)
                 ┌────────────────────┐
  XIAO D7 ──►   1│ SLEEP          IN4 │12   ─── (n/c)
  motor 2 ◄──   2│ OUT1           IN3 │11   ─── (n/c)
  motor 2 ◄──   3│ OUT2           GND │10   ─── common ground
    (n/c) ───   4│ OUT3           VCC │9    ◄── battery +
    (n/c) ───   5│ OUT4           IN2 │8    ◄── XIAO D9
  XIAO D2 ◄──   6│ FAULT          IN1 │7    ◄── XIAO D8
                 └────────────────────┘
```

`SLEEP` and `FAULT` are the same two XIAO pins for both boards: one wire each, joined at both modules.

### N20 motors and wheel positions (top view)

Each N20 has two terminals, wired to one driver channel's two outputs. Direction is fixed in software, so either way round works.

```
                 front (+y)
       motor 1             motor 0
       150°  ╲             ╱  30°
              ╲           ╱
               ┌─────────┐
               │  XIAO   │
               └─────────┘
                    │
                 ───┴───
                 motor 2
                  270°
```

Angles are counter-clockwise from the bot's right (+x), as in `wheel_angle_deg` in [`omni_config.h`](firmware/lib/omnibot_core/src/omni_config.h).

### Power and ground

```
  battery + ──┬──────────────► board 1 VCC
              ├──────────────► board 2 VCC
              └──► 5 V regulator ──► XIAO 5V
  battery − ──────── common ground: board 1 GND, board 2 GND, XIAO GND
```

All grounds must be common. On the bench, power the XIAO from USB *or* the 5V pin, not both, unless your regulator can't feed back into USB.

## Getting started

| Step | Command | Details |
|---|---|---|
| Keys for the bots and the Pi | `python3 ../rocbotnet/protocol/roclink-rfc/tools/provision.py --new --net 4F --format vault 1 2 3` | [pi/README.md](pi/README.md#first-time) |
| The update key (once, on one machine) | `cd firmware && ~/.platformio/penv/bin/python tools/ota_sign.py keygen` | [Staging](#staging-a-new-boards-first-firmware) |
| Another machine: ready to build and push? | `cd firmware && tools/ota_push.py --check` | [`firmware/tools/README.md`](firmware/tools/README.md) |
| A new board: test the motors | `cd firmware && pio run -e staging -t upload && pio device monitor -e staging` | Wi-Fi in `firmware/include/secrets.h` |
| Load its bot firmware over Wi-Fi | `cd firmware && tools/ota_push.py bot1` (`bot2`, `bot3`; `--list` shows staging boards) | keys in `secrets.h`; SSH to the Pi from `pi/inventory.ini` |
| Or flash a bot over USB | `cd firmware && pio run -e bot1 -t upload` | |
| Set up the Pi | `cd pi && ansible-playbook site.yml -K` | [pi/README.md](pi/README.md) |
| Run the tests | `cd firmware && pio test -e native`; `cd webapp && cargo test` | `cargo test` includes a short smoke run of the fuzz targets |
| Fuzz the web app | `cd webapp/fuzz && cargo +nightly fuzz run api` (or `ws`) | [`webapp/fuzz/Cargo.toml`](webapp/fuzz/Cargo.toml); needs `cargo install cargo-fuzz` |

This repository expects [rocbotnet](../rocbotnet) checked out next to it (`../rocbotnet`), for the roclink library.
