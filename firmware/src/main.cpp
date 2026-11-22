// omnibot firmware: the networked build (docs/ARCHITECTURE.md sections 5-6).
//
//   control task (200 Hz, core 1, watchdog): nFAULT -> DriveController -> motors
//   loop() (core 1): Wi-Fi + roclink (link.cpp) -> DRIVE/STOP/SELFTEST into the
//                    controller, STATUS and TEST_REPORT out of it
//   LED task (50 Hz, lowest priority): the diagnostic blink codes (led_code.h),
//                    on its own so it still shows an error when loop() halts
//
// The two share the controller under a mutex. The motors depend only on the
// control task: if the link stalls, commands stop, and the deadman timer stops
// the bot; if the control task stalls, the task watchdog resets the chip, and
// reset leaves the drivers asleep.
#include <Arduino.h>
#include <esp_task_wdt.h>

#include "board_pins.h"
#include "bot_config.h"
#include "config.h"
#include "drive_controller.h"
#include "hal_motors.h"
#include "led_code.h"
#include "link.h"
#include "omni_messages.h"

static constexpr uint32_t kTickMs = 5;          // 200 Hz
static constexpr uint32_t kWatchdogMs = 1000;   // a stalled control task resets the chip
static constexpr uint32_t kLedTickMs = 20;      // 50 Hz: plenty for a 5 Hz blink

static omni::DriveController *dc = nullptr;
static SemaphoreHandle_t dc_lock = nullptr;

// For the LED task, which never takes the controller's lock.
static volatile bool setup_done = false;
static volatile bool setup_failed = false;
static volatile bool fault_recent = false;  // written by the control task

struct Locked {
    Locked() { xSemaphoreTake(dc_lock, portMAX_DELAY); }
    ~Locked() { xSemaphoreGive(dc_lock); }
};

// ------------------------------------------------------------ link callbacks

static void on_command(const omni::msg::Command &c) {
    const uint32_t now = millis();
    Locked l;
    if (c.kind == omni::msg::Kind::Drive) dc->drive(c.twist, now);
    else if (c.kind == omni::msg::Kind::Stop) dc->stop(now);
    else if (c.kind == omni::msg::Kind::SelfTest) dc->start_self_test(now, c.test_step);
}

static void on_session(bool up) {
    Locked l;
    dc->set_authorized(up, millis());  // false stops the motors at once
}

static size_t build_status(int8_t rssi, uint8_t *out, size_t cap) {
    const uint32_t now = millis();
    omni::msg::Status s;
    {
        Locked l;
        s.state = dc->state();
        s.cmd_age_ms = dc->cmd_age_ms(now);
        s.faults = dc->fault_recent(now) ? omni::msg::kFaultDriver : 0;
        dc->duty_percent(s.duty);
    }
    s.rssi = rssi;
    return omni::msg::encode_status(s, out, cap);
}

static bool is_active() {
    Locked l;
    const omni::State st = dc->state();
    return st == omni::State::Driving || st == omni::State::Deadman || st == omni::State::Testing;
}

// Each self-test result goes out with the next kReportSends STATUS frames, so
// one lost frame doesn't lose it (omnibot-web tells repeats apart by `run`).
// Only loop() calls this.
static constexpr uint8_t kReportSends = 3;

static size_t build_report(uint8_t *out, size_t cap) {
    static uint8_t reported_run = 0, sends_left = 0;
    omni::TestReport r;
    {
        Locked l;
        r = dc->last_test();
    }
    if (r.run == 0) return 0;
    if (r.run != reported_run) {
        reported_run = r.run;
        sends_left = kReportSends;
        Serial.printf("[test] self-test %u: result %u, detail 0x%02X\n", r.run, (unsigned)r.result, r.detail);
    }
    if (sends_left == 0) return 0;
    sends_left--;
    return omni::msg::encode_test_report(r, out, cap);
}

// The self-test's pin check: bit i = motor pin i failed; kPinFaultLine = FAULT
// reads low with the drivers asleep. About 5 ms, drivers asleep throughout.
static uint8_t pin_check() {
    hal::PinCheck pc;
    hal::motors_pin_check(&pc);
    uint8_t bad = 0;
    for (int i = 0; i < omni::kMotors * 2; i++) {
        if (pc.stuck_low[i] || pc.stuck_high[i] || pc.bridged_to[i] >= 0) bad |= (uint8_t)(1u << i);
    }
    if (hal::motors_fault()) bad |= omni::kPinFaultLine;
    return bad;
}

// ------------------------------------------------------------- control task

static void control_task(void *) {
    esp_task_wdt_add(nullptr);
    TickType_t last = xTaskGetTickCount();
    for (;;) {
        vTaskDelayUntil(&last, pdMS_TO_TICKS(kTickMs));
        const uint32_t now = millis();
        const bool fault = hal::motors_fault();
        omni::Outputs out;
        {
            Locked l;
            dc->tick(now, fault, &out);
            fault_recent = dc->fault_recent(now);
        }
        if (out.pin_check) {  // the self-test's first step; it leaves the drivers asleep
            const uint8_t bad = pin_check();
            Serial.printf("[test] self-test: pin check %s (0x%02X)\n", bad ? "FAILED" : "passed", bad);
            Locked l;
            dc->pin_check_done(bad, millis());
        } else {
            hal::motors_apply(out);
        }
        esp_task_wdt_reset();
    }
}

// ----------------------------------------------------------------- LED task

static void led_task(void *) {
    TickType_t last = xTaskGetTickCount();
    for (;;) {
        vTaskDelayUntil(&last, pdMS_TO_TICKS(kLedTickMs));
        omni::LedInputs in;
        in.failed = setup_failed || botlink::halted();
        in.setup_done = setup_done;
        in.fault = fault_recent;
        in.wifi = botlink::wifi_up();
        in.session = botlink::in_session();
        const bool lit = omni::led_lit(omni::led_code(in), millis());
        digitalWrite(pins::kLed, lit ? LOW : HIGH);  // active low
    }
}

static void start_watchdog() {
    esp_task_wdt_config_t cfg = {};
    cfg.timeout_ms = kWatchdogMs;
    cfg.idle_core_mask = 0;  // only the tasks that subscribe
    cfg.trigger_panic = true;
    if (esp_task_wdt_reconfigure(&cfg) != ESP_OK) esp_task_wdt_init(&cfg);
}

// --------------------------------------------------------------------- main

void setup() {
    hal::motors_begin();  // first: drivers asleep, inputs low
    pinMode(pins::kLed, OUTPUT);
    digitalWrite(pins::kLed, HIGH);  // off (active low)
    // First, so the LED shows "booting", then an error if setup fails.
    xTaskCreatePinnedToCore(led_task, "led", 2048, nullptr, 1, nullptr, 1);
    Serial.begin(115200);
    // A moment for the USB monitor to attach, so the boot lines aren't lost.
    // Without a host (on battery) this is just a 1.5 s delay, motors asleep.
    for (const uint32_t t0 = millis(); !Serial && millis() - t0 < 1500;) delay(10);

    dc_lock = xSemaphoreCreateMutex();
    static omni::DriveController controller(bot_config());  // starts unauthorized: no session
    dc = &controller;

    start_watchdog();
    xTaskCreatePinnedToCore(control_task, "drive", 4096, nullptr, 5, nullptr, 1);

    const botlink::Callbacks cbs = {on_command, on_session, build_status, is_active, build_report};
    if (!botlink::begin(cbs)) {
        // No security, no session: the controller never authorizes the motors.
        // The LED task blinks the error.
        setup_failed = true;
        for (;;) delay(1000);
    }
    setup_done = true;
}

void loop() {
    botlink::loop();
    vTaskDelay(1);  // yield; frames wait at most a tick
}
