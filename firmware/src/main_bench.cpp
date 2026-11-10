// Bench build: drive the motors from USB serial to check wiring and calibrate.
// No Wi-Fi and no roclink. The drive controller still applies every limit,
// including the deadman timer: a held command is re-sent internally every
// 50 ms until its time runs out.
//
// Commands (one per line):
//   d <vx> <vy> <w> [ms]   drive, each -100..100, for ms (default 1000, max 5000)
//   m <motor> <duty> [ms]  one motor (0..2) at duty -100..100 (capped at max_duty), no mixing
//   s                      stop now
//   i <motor>              flip a motor's polarity
//   t <motor> <trim>       set a motor's trim, 0.50..1.00
//   c                      print the calibration for include/bot_config.h
//   ?                      status
//
// Calibrating: `m 0 50` should spin motor 0 so the bot turns counter-clockwise
// (seen from above). If it turns clockwise, `i 0`. Repeat for 1 and 2. Then
// `d 0 60 0 2000` should drive straight forward; trim the faster side down.
#include <Arduino.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>

#include "board_pins.h"
#include "bot_config.h"
#include "drive_controller.h"
#include "hal_motors.h"

static omni::Config cfg;
static omni::DriveController *dc = nullptr;

// a held DRIVE
static bool hold_active = false;
static omni::Twist hold_twist{0, 0, 0};
static uint32_t hold_until = 0, hold_last_sent = 0;

// a single-motor test, bypassing the controller
static bool raw_active = false;
static int raw_motor = 0;
static float raw_duty = 0;
static uint32_t raw_until = 0;

static char line[64];
static size_t line_len = 0;
static uint32_t last_tick = 0, last_report = 0;

static const char *state_name(omni::State s) {
    switch (s) {
        case omni::State::Booting: return "booting";
        case omni::State::Joining: return "joining";
        case omni::State::Idle: return "idle";
        case omni::State::Driving: return "driving";
        case omni::State::Deadman: return "deadman";
        case omni::State::Fault: return "FAULT";
    }
    return "?";
}

static void rebuild() {
    omni::sanitize(cfg);
    delete dc;
    dc = new omni::DriveController(cfg);
    dc->set_authorized(true, millis());  // the bench stands in for a joined session
    hold_active = false;
}

static void print_config() {
    for (int i = 0; i < omni::kMotors; i++) Serial.printf("    cfg.invert[%d] = %s;\n", i, cfg.invert[i] ? "true" : "false");
    for (int i = 0; i < omni::kMotors; i++) Serial.printf("    cfg.trim[%d] = %.2ff;\n", i, cfg.trim[i]);
}

static void print_status(uint32_t now) {
    int8_t pct[omni::kMotors];
    dc->duty_percent(pct);
    Serial.printf("[bench] %s duty %d %d %d%s\n", state_name(dc->state()), pct[0], pct[1], pct[2],
                  dc->fault_recent(now) ? " fault" : "");
}

static bool motor_arg(const char *s, int *m) {
    char *end;
    long v = strtol(s, &end, 10);
    if (end == s || v < 0 || v >= omni::kMotors) {
        Serial.println("[bench] motor must be 0, 1 or 2");
        return false;
    }
    *m = (int)v;
    return true;
}

static void stop_all(uint32_t now) {
    hold_active = false;
    raw_active = false;
    dc->stop(now);
}

static void handle(char *cmd, uint32_t now) {
    char *argv[5] = {nullptr};
    int argc = 0;
    for (char *tok = strtok(cmd, " \t"); tok && argc < 5; tok = strtok(nullptr, " \t")) argv[argc++] = tok;
    if (argc == 0) return;

    switch (argv[0][0]) {
        case 'd': {
            if (argc < 4) break;
            long vx = constrain(strtol(argv[1], nullptr, 10), -100, 100);
            long vy = constrain(strtol(argv[2], nullptr, 10), -100, 100);
            long w = constrain(strtol(argv[3], nullptr, 10), -100, 100);
            long ms = argc > 4 ? constrain(strtol(argv[4], nullptr, 10), 50, 5000) : 1000;
            raw_active = false;
            hold_twist = omni::Twist{vx / 100.0f, vy / 100.0f, w / 100.0f};
            hold_active = true;
            hold_until = now + (uint32_t)ms;
            hold_last_sent = now;
            dc->drive(hold_twist, now);
            Serial.printf("[bench] drive %ld %ld %ld for %ld ms\n", vx, vy, w, ms);
            return;
        }
        case 'm': {
            int m;
            if (argc < 3 || !motor_arg(argv[1], &m)) break;
            long duty = constrain(strtol(argv[2], nullptr, 10), -100, 100);
            long ms = argc > 3 ? constrain(strtol(argv[3], nullptr, 10), 50, 2000) : 1000;
            hold_active = false;
            dc->stop(now);
            raw_active = true;
            raw_motor = m;
            raw_duty = (duty / 100.0f) * cfg.max_duty;
            raw_until = now + (uint32_t)ms;
            Serial.printf("[bench] motor %d at %ld%% (capped to %.0f%%) for %ld ms\n", m, duty,
                          raw_duty * 100.0f, ms);
            return;
        }
        case 's':
            stop_all(now);
            Serial.println("[bench] stop");
            return;
        case 'i': {
            int m;
            if (argc < 2 || !motor_arg(argv[1], &m)) break;
            cfg.invert[m] = !cfg.invert[m];
            rebuild();
            Serial.printf("[bench] motor %d invert = %s\n", m, cfg.invert[m] ? "true" : "false");
            return;
        }
        case 't': {
            int m;
            if (argc < 3 || !motor_arg(argv[1], &m)) break;
            cfg.trim[m] = strtof(argv[2], nullptr);
            rebuild();
            Serial.printf("[bench] motor %d trim = %.2f\n", m, cfg.trim[m]);
            return;
        }
        case 'c':
            print_config();
            return;
        case '?':
            print_status(now);
            return;
        default:
            break;
    }
    Serial.println("[bench] commands: d vx vy w [ms] | m motor duty [ms] | s | i motor | t motor trim | c | ?");
}

void setup() {
    hal::motors_begin();  // first: drivers asleep, inputs low
    pinMode(pins::kLed, OUTPUT);
    digitalWrite(pins::kLed, HIGH);  // off (active low)
    Serial.begin(115200);
    delay(1500);  // give the USB serial port time to appear
    cfg = bot_config();
    rebuild();
    Serial.println("[bench] omnibot bench build: no network. Type ? or a command.");
    print_config();
    last_tick = millis();
}

void loop() {
    const uint32_t now = millis();

    while (Serial.available()) {
        int c = Serial.read();
        if (c == '\r') continue;
        if (c == '\n') {
            line[line_len] = 0;
            handle(line, now);
            line_len = 0;
        } else if (line_len < sizeof line - 1) {
            line[line_len++] = (char)c;
        }
    }

    if (hold_active) {
        if ((int32_t)(now - hold_until) >= 0) {
            hold_active = false;  // stop re-sending: the deadman timer brings it to zero
        } else if (now - hold_last_sent >= 50) {
            dc->drive(hold_twist, now);
            hold_last_sent = now;
        }
    }

    if (now - last_tick >= 5) {  // 200 Hz
        last_tick = now;
        const bool fault = hal::motors_fault();
        omni::Outputs out;
        dc->tick(now, fault, &out);  // keep the controller's timers running
        if (raw_active) {
            if ((int32_t)(now - raw_until) >= 0 || fault) {
                raw_active = false;
                if (fault) Serial.println("[bench] fault: motor test stopped");
            } else {
                omni::Outputs raw{{0, 0, 0}, true};
                raw.duty[raw_motor] = cfg.invert[raw_motor] ? -raw_duty : raw_duty;
                out = raw;
            }
        }
        hal::motors_apply(out);
        digitalWrite(pins::kLed, out.awake ? LOW : HIGH);
    }

    if (now - last_report >= 250 && (hold_active || raw_active || dc->state() != omni::State::Idle)) {
        last_report = now;
        print_status(now);
    }
}
