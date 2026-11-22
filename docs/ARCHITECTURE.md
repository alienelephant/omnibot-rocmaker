# omnibot architecture

Status: draft. Open questions are marked **OPEN** and collected in §9.

## 1. Constraints

- No internet, ever, at the venue. So no public CA, no NTP, no CDN.
- A Raspberry Pi hosts the web app and the command service, and runs the bots' access point.
- **Users and bots are on different networks.** The bots and the Pi share the Pi's access point; users join a separate router, which the Pi is on by Ethernet. No user can send anything to a bot directly.
- Users are on their own phones and tablets (iOS and Android). We can't install anything on them.
- A user may drive a bot only after the operator allows their request, or while the operator has set that bot open.
- The bot link uses roclink (`../rocbotnet/protocol/roclink-rfc`), in session mode.
- Low latency matters more than delivery: only the newest stick position counts.

## 2. Overview

```
   the users' network                     Raspberry Pi                                the bots' network
 ┌────────────┐ Wi-Fi ┌────────┐ Ethernet ┌──────────────┐ Unix socket ┌───────────────┐ the Pi's AP ┌──────────────┐
 │ browser    ├──────►│ users' ├─────────►│ omnibot-web  ├────────────►│ omnibot-cmd   ├────────────►│ robot        │
 │ joystick UI│◄──────┤ router │◄─────────┤ user botweb  │◄────────────┤ user botcmd   │◄────────────┤ roclink node │
 └────────────┘       └────────┘   eth0   └──────────────┘ SO_PEERCRED └───────────────┘    wlan0    └──────────────┘
  phone / tablet                    HTTP + WebSocket,       fixed binary    roclink session over UDP,    XIAO ESP32-S3
                                    on eth0 only                            AES-128-CCM, on wlan0 only
```

The Pi forwards nothing between eth0 and wlan0, and users never learn the bots' Wi-Fi passphrase. A user's only path to a bot is a joystick message through both services.

| Link | Protects against | How |
|---|---|---|
| users ↔ bots | anyone on the users' network reaching a bot | separate networks: the bots' passphrase is known only to the bots and the Pi; no forwarding; the users' side of the Pi reaches only the web app |
| 1. browser ↔ web | sniffing, injection by outsiders and other users | the router's WPA3 (or WPA2) and client isolation, operator-approved requests, session leases |
| 2. web ↔ cmd | other processes on the Pi, a compromised web app | Unix socket, file permissions, peer uid check, fixed 8-byte messages, clamping again |
| 3. cmd ↔ robot | everything on the air, even on an open network | roclink: per-bot keys, sessions, counters, replay refusal, freshness binding |
| robot itself | everything above failing | message allow-list, speed cap, ramp limit, deadman stop |

**Worst case** with links 1 and 2 fully compromised: someone drives a bot within its speed cap until its deadman stops it. They can't reflash it, can't make it exceed its limits, and can't reach other bots without their keys.

## 3. Link 1: browser ↔ web app

### 3.1 Why no TLS, and what replaces it

With no internet there's no public certificate. A private CA would have to be installed and trusted on every guest's phone, and a self-signed certificate teaches users to click through warnings. So the page is served over plain HTTP, and **the users' Wi-Fi does the work**. These are settings on the users' router, not on the Pi:

- **WPA3-SAE**, if the router offers it. Each client gets its own keys, so knowing the passphrase doesn't let you decrypt another phone's traffic, unlike WPA2-PSK. Android 10+ and iOS 13+ support it; WPA3 transition mode (WPA2 + WPA3) is the fallback for older phones, and it reopens passive sniffing for WPA2 clients.
- **Client isolation** (often "AP isolation" or "guest network"). Phones can't reach each other, so there's no ARP spoofing or MITM between users. The Pi, on a LAN port, stays reachable.
- **The router dedicated to users**, ideally: not the network you manage things from. The Pi's firewall lets that network reach only the web app, SSH (key-only, optionally limited to `omnibot_admin_sources`), mDNS and ping.
- **Residual risk:** anyone with the passphrase could run an evil-twin AP. That's accepted: §6 bounds the damage.

**The bots' network is the Pi's own access point** (its built-in brcmfmac radio, 2.4 GHz like the bots), with `ap_isolate=1` so bots can't reach each other. It runs WPA2-PSK, which is all brcmfmac can do as an AP. The passphrase is known only to the bots and the Pi, so no user is ever on that network. The bot link's security still comes entirely from roclink (§5), which is designed for open or untrusted carriers; the Wi-Fi only keeps users off the bots' network. For WPA3 there, use a USB adapter with an mt76 driver (MT7612U, MT7921AU) and `omnibot_ap_security: wpa3`. The ESP32-S3 supports SAE as a station.

### 3.2 Phones on a network without internet

The users' router does DHCP and DNS, so the Pi needs a **fixed address on it** (a DHCP reservation). Users open `http://<that address>/`, or `http://<pi hostname>.local/` (Avahi runs on the users' side).

If the router has no internet, phones that see "no internet" may send traffic over cellular, or offer to disconnect. Addresses on the Wi-Fi's own subnet still go over Wi-Fi on current iOS and Android, so the app keeps working. The web app also answers the OS connectivity checks, which helps only if the router's DNS points those names at the Pi (optional, on the router):
- Apple: `/hotspot-detect.html` returns the `Success` page;
- Android: `/generate_204` returns 204.

**To test on real devices.** The fallback is telling users to keep the connection, or to turn off mobile data.

Users join with two QR codes on a sign: the router's `WIFI:T:SAE;S:…;P:…;;` code, then `http://<the Pi's address>/`.

### 3.3 Joining a bot

1. The landing page lists the bots the command service reports online, and whether each is free.
2. The user picks a bot and taps **Request** (`POST /api/request {bot}`). The web app creates a session at once (a random 256-bit cookie: `HttpOnly`, `SameSite=Strict`, `Path=/`), and the request waits with a ticket number (100–999), shown on the phone and on the operator page so the operator can match it to a person.
3. The operator page shows the request (no sound, no flash) with **Allow** and **Deny**. Allow turns that session into a **lease** on the bot; the phone's next look at the bot list (every second while waiting) takes it to the drive page. Deny, or no answer within `request_timeout_s` (default 60 s), and the phone is told and can ask again. The phone can cancel (`POST /api/cancel`).
4. **Open bots:** the operator can set any bot **open**. Then Request (shown as "Drive") gets the lease at once, with no answer needed. It's a switch per bot on the operator page, and it isn't kept: restarting `omnibot-web` makes every bot closed again.
5. One request per bot at a time: anyone else sees the bot as taken. One request and one lease per session: asking for another bot moves the request, and getting it ends the lease on the first.
6. The lease belongs to one session. It ends when the user leaves, after **OPEN** N seconds of no input, after a maximum drive time, or when the operator ends it. Ending a lease sends STOP.
7. Flooding: at most 30 requests a minute in all.

**Access (decided): the operator approves each request, or opens a bot.** Anyone on the users' Wi-Fi can ask; the operator decides. An open bot can be driven by anyone on that Wi-Fi, first come first served, so open a bot only while someone is watching. Requests and sessions live in RAM only, so restarting `omnibot-web` ends every lease and drops every request.

### 3.4 The WebSocket

- `GET /ws/drive`, upgraded only with a valid session cookie that holds a lease, and an `Origin` that matches the server. No CORS headers anywhere.
- **Up (browser → server), binary:** a 3-byte DRIVE, `vx:i8 vy:i8 w:i8`, each in −100..100, sent about every 33 ms (30 Hz) while either control is held, with one zero frame when both are released; or the 1-byte STOP, `01`. Any other length, an out-of-range value or a text frame closes the socket. Every frame counts as input for the lease's idle timer.
- **Down (server → browser), binary:** `91 bot` (hello) on connect, then the cmd → web messages for that bot (`81` STATUS, `82` online, `83` offline, §4), and `90 reason` when the lease ends, before the server closes the socket.
- Closing the page sends STOP. The lease stays until it goes idle, so reloading the page doesn't lose the bot.
- The server checks the range, drops anything faster than one DRIVE per 18 ms per page, and omnibot-cmd clamps and rate-limits again.
- The UI maps its controls to (vx, vy, w), so changing the control scheme never touches the server, the protocol or the firmware.

### 3.5 Controls (decided: a ball and two turn buttons)

Landscape: STOP and the turn buttons on the left (left thumb), the ball on the right (right thumb). Portrait: STOP and the turn buttons above the ball.

```
 ┌──────────────────────────────────────────────┐
 │  [bot 2 ● connected]   status line  [Leave]  │
 │                            ╭───────╮         │
 │      ( STOP )             ╱    │    ╲        │
 │      (↺) (↻)             │ ────●──── │       │
 │      motor bars           ╲    │    ╱        │
 │                            ╰───────╯         │
 └──────────────────────────────────────────────┘
```

- **The ball:** drag it the way the bot should go, measured from the bot's front (up is forward, right slides right). How far it's dragged is the speed: `vx`, `vy` in −100..100 inside a circle, with an 8% deadzone. It springs back when let go.
  - Forward / back runs only the front wheels: M0 = 0.87·vy, M1 = −0.87·vy, M2 = 0.
  - Sideways is mostly the back wheel: M2 = vx, and the front wheels each run at half against it (M0 = M1 = −0.5·vx). M2 alone would also spin the bot, since it pushes along its tangent at the back; the front wheels' half cancels that turn.
- **↺ / ↻ (hold):** turn with the back wheel only (`w = ∓100`, clockwise positive): M2 = −`rotate_gain`·w, front wheels off. The bot pivots near the front and drifts sideways a little. Which wheels turn is the firmware's `spin_wheels` (default `{0, 0, 1}`; `{1, 1, 1}` spins in place on all three). The buttons work together with the ball.
- **Letting go of everything stops the bot** (one zero frame).
- A big STOP button sends STOP and releases nothing. The lease stays, so the user can carry on.
- Touches are tracked by pointer id with Pointer Events, which handle multi-touch on iOS and Android. `touch-action: none` on the controls, and no zoom.
- Lost focus, a hidden tab or a lost WebSocket sends a zero frame if it can, and the bot's deadman timer covers the rest.

### 3.6 Lease policy (3 bots, 3 drivers)

- One driver per bot, and one bot per session.
- Idle timeout: 60 s with no input. Maximum drive time: **OPEN**, the operator's choice (default 10 min, 0 = no limit).
- When a lease ends, the bot stops and shows as free again.

### 3.7 Hardening

- All assets are served from the Pi with a strict CSP (`default-src 'self'`), with no inline script and no third-party code.
- Requests are plain POSTs protected by `SameSite=Strict` and an `Origin` check. A session token is always one the server made: a cookie it never issued gets a fresh one.
- **Fuzzed.** The users' API is one route table (`USER_API` in `app.rs`) that both builds the router and drives the fuzzer (`webapp/fuzz`, libFuzzer). Request bodies come from each route's serde type, and each input is a sequence of requests with chosen methods, hosts, origins, cookies and bodies, including requests for real bots, issued tokens, and the operator allowing, denying and opening bots. Every response must:
  - carry the security headers;
  - set cookies only `HttpOnly; SameSite=Strict`, and a session only on a successful same-origin request;
  - answer with a status the route documents;
  - never let a cross-origin POST succeed.

  After each step, the registry's invariants must hold, and no HTTP request may ever send a DRIVE. The WebSocket message decoder is a second target.
- **Operator page:** it lists bots, shows and answers requests, opens bots, ends leases, stops all bots and runs a bot's motor self-test (§6.2). It's served on a **separate listener bound to localhost**, reached over an SSH tunnel, with its own password. Never on the users' network: `omnibot-web` refuses an operator address equal to the app's, or a wildcard (`0.0.0.0`, `::`).

## 4. Link 2: web app ↔ command service

- Two system users: `botweb` runs `omnibot-web`, `botcmd` runs `omnibot-cmd`. Both run as hardened systemd units (`NoNewPrivileges`, `ProtectSystem=strict`, `PrivateTmp`, no capabilities). `omnibot-web` gets `RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX`. Only `omnibot-cmd` can read the bot keys.
- The socket is `/run/omnibot/cmd.sock`, in a directory with mode `0750 botcmd:omnibot`. `botweb` is the only member of the `omnibot` group.
- `omnibot-cmd` checks `SO_PEERCRED` on every connection and accepts only `botweb`'s uid.
- **Messages are fixed-size binary** on a stream socket, with nothing parsed as text. Web → cmd messages are always 8 bytes. A cmd → web message's type byte fixes its length. The first malformed message closes the connection, and a closed connection STOPs every bot.

| Direction | Message | Layout |
|---|---|---|
| web → cmd | DRIVE | `type=1:u8 bot:u8 vx:i8 vy:i8 w:i8 pad:u8[3]` |
| web → cmd | STOP | `type=2:u8 bot:u8 pad:u8[6]` |
| web → cmd | STOP_ALL | `type=3:u8 pad:u8[7]` |
| web → cmd | SELFTEST | `type=4:u8 bot:u8 step:u8 pad:u8[5]` (step 0: every motor; 1-6: one step, step-1) |
| cmd → web | STATUS | `type=0x81:u8 bot:u8` + the bot status (§5.4) |
| cmd → web | ONLINE / OFFLINE | `type=0x82/0x83:u8 bot:u8` |
| cmd → web | TEST_REPORT | `type=0x84:u8 bot:u8` + the test report (§5.4) |

- `omnibot-cmd` checks it knows the bot, clamps to ±100 again, and rate-limits per bot. It has **no other message types**. The web app sends SELFTEST only for an online bot with no lease, and refuses requests while the bot is testing. The web app can't send a raw frame, choose a schema or touch keys.
- **OPEN:** whether `omnibot-cmd` also enforces that only one driver per bot is sending, as a second check on the web app's lease. Cheap to add: the web app tags each DRIVE with a lease id.

## 5. Link 3: command service ↔ robot (roclink)

### 5.1 Roles

- `omnibot-cmd` is a **roclink gateway**, address `0xFF01`, on UDP port **3335** at `10.42.1.1`, on omnibot's own roclink net **`0x4F`**. The bots are nodes `0x0001`–`0x0003` (the bot number) and join `0xFF01` directly, not "any gateway". The bots' network is `10.42.1.0/24`, so it can't be confused with the scavenger hunt's `roclink-nodes` (`10.42.0.0/24`). It also does the hub's §9.1 duties, because it is the only gateway: a per-bot downlink `seq` that is persisted and starts at a random value, plus replay state.
- It links the roclink C library through FFI (the `cc` crate, compiling `roclink-rfc/src/*.c`). The protocol code isn't rewritten in Rust; Rust only wraps it.
- Each bot is an **always-listening** node in **session mode** (§10.8). It joins at boot, and the motors stay disabled until the join succeeds.
- Keys: each bot is provisioned with its chain key by `roclink-rfc/tools/provision.py`. The Pi holds the bots' **enrolled peer records**, not the master key; the master stays offline on the bench Mac. A stolen bot exposes only its own key; a stolen Pi exposes the bots enrolled on it.

### 5.2 Work needed in roclink-rfc

- **Implement session mode** (§10.8: JOIN_REQ/JOIN_ACK, session key derivation, session counters, lifetime and re-join) in `roclink_secure.c`, with test vectors. It's specified but not built yet.
- Done in roclink 0.4 (rocbotnet branch `roclink-session-mode`). The firmware refuses to build against an older roclink.

### 5.3 Traffic and timing

| Frame | Direction | Rate | Flags |
|---|---|---|---|
| DRIVE | cmd → bot | the browser's rate, at most 50 Hz | none: never acknowledged or retransmitted (a stale drive frame is worse than a lost one) |
| STOP | cmd → bot | on lease end, operator stop, or shutdown | `ACK_REQ`, retried until acknowledged or 1 s |
| STATUS | bot → cmd | 5 Hz while moving or testing, 1 Hz when idle, and at once after a join | none, except a liveness probe: `ACK_REQ` on the next STATUS when no gateway frame arrived for 1 s |
| SELFTEST | cmd → bot | when the operator asks | `ACK_REQ`, retried until acknowledged or 1 s, like STOP (a STOP replaces it) |
| TEST_REPORT | bot → cmd | after each STATUS, for the 3 STATUS frames after a test ends | none: sent 3 times instead, `run` tells repeats apart |

STATUS also serves as the heartbeat and refreshes the downlink **binding**. Each DRIVE frame is bound to the bot's latest STATUS `fcnt`. A DRIVE frame sealed against the previous STATUS, still in flight when the bot sends a new one, fails verification and is dropped. The loss is roughly the round-trip time divided by the STATUS interval: at 5 Hz and 5–20 ms round trips, about 2–10% of DRIVE frames. The deadman timer tolerates that easily, since it needs one valid frame in 250 ms. That's why STATUS runs at 5 Hz, not 10. If bench tests show it matters, the alternative is a roclink spec change that also accepts a binding to the previous uplink.

**Session liveness and joining** (`omni::LinkPolicy`, `lib/omnibot_core`, host-tested):
- **Liveness:** any gateway frame that authenticates under the session proves the gateway still has it. After 1 s with none, the next STATUS asks for an ACK. After 3.5 s with none, the session is declared gone: the motors are de-authorized and the bot joins again. While driving, DRIVE frames at 30 Hz keep it alive without probes.
- **Joining:** send a JOIN_REQ, resend the same bytes once after 300 ms, then back off 1 s, doubling up to 8 s, before a new JOIN_REQ. The cap is short so a bot is back within seconds of a Pi restart. A session is re-joined at 90% of `lifetime_s`.
- **Key ratchet once per session** (roclink SECURITY.md R5, clockless): the bot stores the epoch of its last successful join. If it joins again in that epoch, it moves to the next epoch first.

**Latency budget** (target: under 50 ms from touch to wheel): about 5–20 ms phone → Pi (phone power save) + under 1 ms Unix socket + 2–5 ms Pi → bot. The firmware must call `esp_wifi_set_ps(WIFI_PS_NONE)`: by default the ESP32 adds 100 ms or more.

### 5.4 Application schemas

Schemas `0x20` (DRIVE), `0x21` (STOP), `0x22` (STATUS), `0x23` (SELFTEST), `0x24` (TEST_REPORT). omnibot has its own net, so they can't collide with the scavenger hunt's. The payloads are fixed length: a wrong length means the frame is dropped.

- **DRIVE (down, 4 B):** `vx:i8 vy:i8 w:i8 flags:u8`. Bit 0 of `flags` is estop; the other bits must be 0.
- **STOP (down, 1 B):** `reason:u8` (lease end, operator, shutdown).
- **STATUS (up, 8 B):** `version:u8 state:u8 rssi:i8 cmd_age_ms:u8 faults:u8 duty[3]:i8`. A wrong `version` or length means the frame is dropped; a later layout gets a new version.
  - `duty` is what each motor is *actually* driven at, after the cap, ramp and normalization. That's the honest "motor reading" without encoders or current sensing, and it shows the driver when firmware limits are holding the bot back.
  - `state`: booting, joining, idle, driving, deadman, fault, testing.
  - `faults`: bit 0 = a DRV8833 reports a fault (the shared `FAULT` line, §6.1). Other bits are reserved and 0.
- **SELFTEST (down, 1 or 2 B):** `test:u8`. `[1]`: the motor test, every step. `[2, step:u8]`: one step on its own, 0-5 (motor `step/2`, forward if even).
- **TEST_REPORT (up, 4 B):** `version=1:u8 run:u8 result:u8 detail:u8`. `run` counts the bot's tests and refusals from 1. `result` and `detail`:
  - 0 passed (every step ran; detail 0);
  - 1 pin fault (detail bit *i* = motor pin *i*, motor *i*/2, IN1 when *i* is even; bit 6 = `FAULT` low with the drivers asleep);
  - 2 driver fault (detail = the step, 0–5, when `FAULT` went low);
  - 3 aborted (detail 1 STOP, 2 session lost, 3 DRIVE);
  - 4 refused (detail 1 busy, 2 driver fault, 3 not authorized).

## 6. Firmware safety (the last line of defence)

- **Allow-list:** only DRIVE, STOP, SELFTEST and roclink control frames are acted on. Any other schema, length or unauthenticated frame is dropped, before the payload is parsed.
- **Motors off by default:** DRV8833 `nSLEEP` is held low at boot, until the session is joined, and on any fault. `nFAULT` is read and reported.
- **Deadman timer:** if no valid DRIVE arrives for 250 ms, the bot ramps to zero. If none arrives for 1 s, it puts the drivers to sleep. A FreeRTOS task enforces this, independent of the network task, with the task watchdog enabled.
- **Limits applied in firmware**, whatever arrives: a configured speed cap (`MAX_DUTY`), an acceleration ramp, and normalization so no wheel exceeds 100%.
- **Kinematics:** a kiwi drive, with wheels at 30° (front right), 150° (front left) and 270° (back): `wheel_i = −sin(θ_i)·vx + cos(θ_i)·vy − R·w`, scaled to the largest wheel speed.
- **No unsigned OTA.** A bot build has no update path: it changes over USB only. Over the air, only a **staging** board (`src/main_staging.cpp`: the motor test a new board gets over USB) takes an update, once, to become a bot:
  - it accepts only images signed with the update key (ECDSA P-256 over SHA-256, checked on the board before the boot partition switches). The private key stays on the build machine, never on the Pi; the board holds the public key;
  - the check is the staging firmware's own, not the ESP32 core's `Update.installSignature()`: in arduino-esp32 3.3.7, `Update.begin()` undoes it, and the core then accepts any image (found on the bench: a tampered image got as far as activation). Tested on hardware: tampered, unsigned and wrong-key images are refused; a signed one boots;
  - the push (`tools/ota_push.py`) runs from the build machine through an SSH tunnel to the Pi, which opens the HTTP connection to the board on the bots' network. The Pi's firewall needs no new rule, and the Pi never stores the image;
  - a bot image carries that bot's chain key. It crosses the tunnel encrypted, then the bots' Wi-Fi (WPA2 or WPA3, between the Pi and the board only, `ap_isolate`). Anyone on the bots' network who can decrypt it could read that key, as with any traffic there;
  - a staging board takes any correctly signed image, including another bot's. Which bot it becomes is the pusher's choice.
- **Motor self-test (§6.2):** the operator can run the staging bench test on a working bot.
- **Portable core:** kinematics, limits, deadman logic and message decoding are plain C++ with no Arduino or ESP-IDF calls, unit-tested on the host. Only `hal_*.cpp` touches GPIO, LEDC PWM (20 kHz) and Wi-Fi.

### 6.1 Hardware notes

- **No encoders and no current sensing.** The 12-pin module in use doesn't break out the DRV8833's `AISEN`/`BISEN` pins (cheap breakouts tie them to GND), so all speed control is open loop, so wheel speeds differ between motors and drift over a run. A per-motor trim (`TRIM[3]`, set on the bench and stored in flash) corrects straight-line drift.
- **DRV8833 module pins.** The module is the common 12-pin breakout: `SLEEP`, `OUT1`–`OUT4`, `FAULT` on one side; `IN1`–`IN4`, `VCC`, `GND` on the other. Channel A is `IN1`/`IN2` → `OUT1`/`OUT2`, channel B `IN3`/`IN4` → `OUT3`/`OUT4`. **`VCC` is the motor supply** (2.7–10.8 V), not a logic supply. (Other breakouts name the same pins `AIN1`/`BIN1`, `EEP`/`ULT` and `VM`.)
  - `FAULT` (nFAULT) is open-drain and active low. It's pulled low on overcurrent, overtemperature or undervoltage. Wire both modules' `FAULT` pins together to one GPIO with the internal pull-up (a wired-OR), and read it as "some driver faulted".
  - `SLEEP` (nSLEEP): many of these modules pull it high on the board, so **the drivers are awake at power-up unless the firmware acts**. Wire both modules' `SLEEP` to one GPIO, and drive it low as the firmware's first act. To be safe even before the firmware runs, add a 10 kΩ pull-down if the module's pull-up allows it; check on the bench.
- **Pin budget on the XIAO ESP32-S3: 8 of its 11 GPIOs.**

  | Signal | Board 1 | Board 2 | GPIOs |
  |---|---|---|---|
  | Motor inputs | IN1/IN2 (motor 0), IN3/IN4 (motor 1) | IN1/IN2 (motor 2); IN3/IN4 unconnected (internal pull-downs) or tied to GND | 6 |
  | `SLEEP` (nSLEEP) | tied together | | 1 |
  | `FAULT` (nFAULT) | tied together (open-drain wired-OR) | | 1 |

  Keep the motor inputs off GPIO3 (D2, a strapping pin), GPIO43 (D6, UART0 TX, which the boot ROM drives) and GPIO44 (D7, UART0 RX, which may idle high at reset), so they stay low through boot; those pins are fine for `SLEEP` or `FAULT`. The pin map lives in one header (`board_pins.h`), set once the wiring is fixed.

### 6.2 Motor self-test

The staging build's bench test, on a working bot, from the operator page (a button on each online bot nobody is driving).

- **Steps:** the pin check with the drivers asleep (as in staging: each motor input must drive high, none may be bridged or tied to 3.3 V, and `FAULT` must read high). Then each motor forward and reverse in turn, at 40% (capped at `MAX_DUTY`) for 1 s, with 0.5 s pauses. About 10 s in all. Polarity (`invert[]`) applies, so a correct bot turns anticlockwise on every "forward" step.
- **Only from idle:** authorized, not moving, no driver fault. Otherwise it's refused, and the refusal is reported.
- **Ends early on:** STOP (so STOP ALL ends it), a DRIVE (which then drives as asked), losing the session, or a driver fault. A failed pin check runs no motor: spinning could damage the XIAO.
- **Reporting:** STATUS shows `testing`, at 5 Hz, and its `duty` shows the step, so the operator page names the wheel that should be turning. The result is a TEST_REPORT (§5.4). Whether each wheel actually turned is the operator's call: there are no encoders.
- **One wheel at a time:** the operator page's **Wheels** buttons run a single step (one motor, one direction) for 2 s, with the same pin check, rules and reporting. It's for finding which wheel or direction misbehaves.
- The test is part of `DriveController` (portable core, host-tested); the firmware only runs the pin check when the controller asks.

## 7. The Pi

The Ansible is in `pi/` (`pi/README.md` is the runbook).

- **Raspberry Pi 3** (a 3 B+ on the bench) with 64-bit Raspberry Pi OS Lite (Bookworm or later). It has 1 GB RAM, and one radio that can run only one access point.
  - **Rust is cross-compiled on the controlling machine** (`cargo build --target aarch64-unknown-linux-gnu`, with `aarch64-linux-gnu-gcc` for roclink's C files; cargo-zigbuild on macOS) and Ansible copies the binaries over. Building on a Pi 3 is slow and can run out of memory.
  - roclink's AES comes from Rust's `aes` crate (roclink's `ROCLINK_CRYPTO_CUSTOM` hook), not OpenSSL. The binaries then need only glibc ≥ 2.34, which the playbook checks. The whole test suite also passes as aarch64 binaries under QEMU.
- **Two networks, one interface each:**

  | | the bots' network | the users' network |
  |---|---|---|
  | Interface | `wlan0`, the Pi's access point | `eth0`, to the users' router |
  | Who | the bots and the Pi | phones and the Pi (and whoever else the router lets on) |
  | Pi address | `10.42.1.1` (the firmware's `GATEWAY_IP`) | a DHCP reservation on the router |
  | Listening | `omnibot-cmd`, UDP 3335 | `omnibot-web`, TCP 80; SSH; Avahi |
  | DHCP / DNS | dnsmasq, DHCP only | the router's |

  The playbook checks that each service listens on its own network's address and nowhere else. IP forwarding is off.
- **Roles:**
  - `pi_base`: OS checks, packages, key-only SSH, Avahi kept off the bots' network.
  - `omnibot_ap`: the bots' access point (hostapd with `ap_isolate`; dnsmasq for DHCP), checks on the users' side, no forwarding, and the firewall for both networks.
  - `omnibot`: build, the `botcmd`/`botweb` users, keys and configs, hardened systemd units, and checks.
- **nftables** (one table of its own, `inet omnibot_ap`):
  - from the bots: DHCP; the roclink UDP port, by MAC when MACs are configured; ping. Everything else is dropped, including DNS, HTTP and SSH;
  - from the users: TCP 80; SSH, limited to `omnibot_admin_sources` when that's set; DHCP replies, mDNS, ping, ICMPv6. Other TCP is reset so phones fail fast, everything else is dropped, and UDP 3335 is never reachable;
  - nothing is forwarded, in either direction. Bot-to-bot traffic never reaches IP: hostapd's `ap_isolate` stops it at the AP.
- **Bots can get fixed DHCP leases by MAC** (`10.42.1.<10+id>`). Identity still comes from the roclink address and key, never from the IP or MAC.
- **The operator page listens on the Pi's localhost**, reached through `ssh -L`. It can't be reached from either network.

## 8. Repository

`omnibot-rocmaker` stays its own repository. It expects rocbotnet checked out next to it (`../rocbotnet`), the same relative-path convention rocbotnet uses internally.

- `firmware/`: PlatformIO, with `lib_deps = symlink://../../rocbotnet/protocol/roclink-rfc`.
- `webapp/`: a Cargo workspace with `omnibot-web`, `omnibot-cmd` and `omnibot-proto` (the shared message structs). `omnibot-cmd`'s `build.rs` compiles `../../rocbotnet/protocol/roclink-rfc/src/*.c` with the `cc` crate.
- `pi/`: the Ansible for the Pi.
- Session-mode work (§5.2) is done in rocbotnet's `roclink-rfc` and committed there.

## 9. Decisions and remaining questions

Decided: operator-approved requests or open bots; a ball and two turn buttons; Pi 3; no encoders, no current sense, no battery measurement; 3 bots, 3 drivers, one bot each; a separate repository; DRV8833 modules break out nFAULT (`FAULT`); users and bots on separate networks (users on a router, by Ethernet to the Pi; the bots on the Pi's own access point).

Still open, none of it blocking the start:
1. Maximum drive time per lease (default 10 min).
2. The firmware pin map, and whether the modules pull `SLEEP` (nSLEEP) high on the board (§6.1).
3. ~~The roclink net id, UDP port and schema numbers~~: net `0x4F`, port 3335, schemas `0x20`–`0x22` (§5.1, §5.4).
4. Whether `omnibot-cmd` enforces lease ids as a second check (§4). Recommended: yes.
