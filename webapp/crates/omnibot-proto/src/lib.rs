//! omnibot's message formats (docs/ARCHITECTURE.md sections 4 and 5.4).
//!
//! - [`bot`]: the payloads inside roclink frames, byte for byte the same as
//!   the firmware's `omni_messages.h`.
//! - [`ipc`]: the Unix-socket messages between omnibot-web and omnibot-cmd.
//!
//! Every decoder is strict: exact lengths, every field in range, reserved
//! bits and padding zero. Anything else is `None` and must be dropped.

pub mod bot {
    pub const SCHEMA_DRIVE: u8 = 0x20;
    pub const SCHEMA_STOP: u8 = 0x21;
    pub const SCHEMA_STATUS: u8 = 0x22;
    pub const SCHEMA_SELFTEST: u8 = 0x23;
    pub const SCHEMA_TEST_REPORT: u8 = 0x24;

    /// SELFTEST payload: which test. `[1]`: every motor in turn.
    pub const SELFTEST_MOTORS: [u8; 1] = [1];
    /// `[2, step]`: one motor, one direction. Step 0-5 = motor step/2, forward if even.
    pub const SELFTEST_WHEEL: u8 = 2;
    pub const SELFTEST_STEPS: u8 = 6;

    /// The SELFTEST payload: every motor (`None`), or one step.
    pub fn selftest_payload(step: Option<u8>) -> Vec<u8> {
        match step {
            None => SELFTEST_MOTORS.to_vec(),
            Some(s) => vec![SELFTEST_WHEEL, s],
        }
    }

    pub const AXIS_MAX: i8 = 100;

    /// A drive command: each axis -100..=100 (vx right, vy forward, w clockwise).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct Drive {
        vx: i8,
        vy: i8,
        w: i8,
    }

    fn clamp(v: i8) -> i8 {
        v.clamp(-AXIS_MAX, AXIS_MAX)
    }

    impl Drive {
        /// Clamps each axis into range.
        pub fn new(vx: i8, vy: i8, w: i8) -> Self {
            Drive { vx: clamp(vx), vy: clamp(vy), w: clamp(w) }
        }
        /// The axes only if all are in range.
        pub fn checked(vx: i8, vy: i8, w: i8) -> Option<Self> {
            let ok = |v: i8| (-AXIS_MAX..=AXIS_MAX).contains(&v);
            (ok(vx) && ok(vy) && ok(w)).then_some(Drive { vx, vy, w })
        }
        pub fn vx(&self) -> i8 {
            self.vx
        }
        pub fn vy(&self) -> i8 {
            self.vy
        }
        pub fn w(&self) -> i8 {
            self.w
        }
        /// DRIVE payload: vx vy w flags (flags 0; estop is sent as a STOP instead).
        pub fn encode(&self) -> [u8; 4] {
            [self.vx as u8, self.vy as u8, self.w as u8, 0]
        }
        /// Strict DRIVE decode (for tests and tools; the bot has its own).
        pub fn decode(p: &[u8]) -> Option<Self> {
            let [vx, vy, w, flags] = <[u8; 4]>::try_from(p).ok()?;
            if flags != 0 {
                return None;
            }
            Drive::checked(vx as i8, vy as i8, w as i8)
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[repr(u8)]
    pub enum StopReason {
        Unspecified = 0,
        LeaseEnded = 1,
        Operator = 2,
        Shutdown = 3,
    }

    impl StopReason {
        pub fn encode(self) -> [u8; 1] {
            [self as u8]
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[repr(u8)]
    pub enum BotState {
        Booting = 0,
        Joining = 1,
        Idle = 2,
        Driving = 3,
        Deadman = 4,
        Fault = 5,
        Testing = 6,
    }

    impl BotState {
        pub fn from_u8(v: u8) -> Option<Self> {
            Some(match v {
                0 => BotState::Booting,
                1 => BotState::Joining,
                2 => BotState::Idle,
                3 => BotState::Driving,
                4 => BotState::Deadman,
                5 => BotState::Fault,
                6 => BotState::Testing,
                _ => return None,
            })
        }
    }

    pub const STATUS_VERSION: u8 = 1;
    pub const STATUS_LEN: usize = 8;
    pub const FAULT_DRIVER: u8 = 0x01;

    /// STATUS: version state rssi cmd_age_ms faults duty[3].
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Status {
        pub state: BotState,
        pub rssi: i8,
        pub cmd_age_ms: u8,
        pub faults: u8,
        pub duty: [i8; 3],
    }

    impl Status {
        pub fn decode(p: &[u8]) -> Option<Self> {
            let b = <[u8; STATUS_LEN]>::try_from(p).ok()?;
            if b[0] != STATUS_VERSION || b[4] & !FAULT_DRIVER != 0 {
                return None;
            }
            let duty = [b[5] as i8, b[6] as i8, b[7] as i8];
            if duty.iter().any(|d| !(-100..=100).contains(d)) {
                return None;
            }
            Some(Status { state: BotState::from_u8(b[1])?, rssi: b[2] as i8, cmd_age_ms: b[3], faults: b[4], duty })
        }

        pub fn encode(&self) -> [u8; STATUS_LEN] {
            [
                STATUS_VERSION,
                self.state as u8,
                self.rssi as u8,
                self.cmd_age_ms,
                self.faults,
                self.duty[0] as u8,
                self.duty[1] as u8,
                self.duty[2] as u8,
            ]
        }
    }
}

pub mod bot_test {
    //! The motor self-test's result: TEST_REPORT, `version run result detail`
    //! (the firmware's `TestReport`, drive_controller.h).

    pub const TEST_REPORT_VERSION: u8 = 1;
    pub const TEST_REPORT_LEN: usize = 4;
    /// PinFault detail bit: FAULT reads low with the drivers asleep.
    pub const PIN_FAULT_LINE: u8 = 0x40;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TestOutcome {
        /// Every step ran; whether each wheel turned is for the operator to see.
        Passed,
        /// Bit i: motor pin i failed (motor i/2, IN1 if i is even); bit 6: FAULT low.
        PinFault { pins: u8 },
        /// FAULT went low during this step (0-5).
        DriverFault { step: u8 },
        Aborted { why: TestAbort },
        Refused { why: TestRefusal },
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TestAbort {
        Stop,
        SessionLost,
        Drive,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TestRefusal {
        Busy,
        Fault,
        NotAuthorized,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TestReport {
        /// Counts every start or refusal on the bot, from 1 (wraps, skipping
        /// 0): the bot sends each report a few times, and this tells repeats apart.
        pub run: u8,
        pub outcome: TestOutcome,
    }

    impl TestReport {
        pub fn decode(p: &[u8]) -> Option<Self> {
            let [version, run, result, detail] = <[u8; TEST_REPORT_LEN]>::try_from(p).ok()?;
            if version != TEST_REPORT_VERSION || run == 0 {
                return None;
            }
            let outcome = match (result, detail) {
                (0, 0) => TestOutcome::Passed,
                (1, d) if d != 0 && d & !(0x3F | PIN_FAULT_LINE) == 0 => TestOutcome::PinFault { pins: d },
                (2, d) if d < 6 => TestOutcome::DriverFault { step: d },
                (3, 1) => TestOutcome::Aborted { why: TestAbort::Stop },
                (3, 2) => TestOutcome::Aborted { why: TestAbort::SessionLost },
                (3, 3) => TestOutcome::Aborted { why: TestAbort::Drive },
                (4, 1) => TestOutcome::Refused { why: TestRefusal::Busy },
                (4, 2) => TestOutcome::Refused { why: TestRefusal::Fault },
                (4, 3) => TestOutcome::Refused { why: TestRefusal::NotAuthorized },
                _ => return None,
            };
            Some(TestReport { run, outcome })
        }

        pub fn encode(&self) -> [u8; TEST_REPORT_LEN] {
            let (result, detail) = match self.outcome {
                TestOutcome::Passed => (0, 0),
                TestOutcome::PinFault { pins } => (1, pins),
                TestOutcome::DriverFault { step } => (2, step),
                TestOutcome::Aborted { why } => (3, why as u8 + 1),
                TestOutcome::Refused { why } => (4, why as u8 + 1),
            };
            [TEST_REPORT_VERSION, self.run, result, detail]
        }
    }
}

pub mod ipc {
    //! omnibot-web <-> omnibot-cmd over a Unix stream socket. Every message has
    //! a fixed size: web -> cmd always [`WEB_MSG_LEN`] bytes; cmd -> web a
    //! type byte whose value fixes the length ([`CmdMsg::len_for`]).

    use crate::bot::{Drive, Status, STATUS_LEN};
    use crate::bot_test::{TestReport, TEST_REPORT_LEN};

    pub const WEB_MSG_LEN: usize = 8;

    const T_DRIVE: u8 = 0x01;
    const T_STOP: u8 = 0x02;
    const T_STOP_ALL: u8 = 0x03;
    const T_SELFTEST: u8 = 0x04;
    const T_STATUS: u8 = 0x81;
    const T_ONLINE: u8 = 0x82;
    const T_OFFLINE: u8 = 0x83;
    const T_TEST_REPORT: u8 = 0x84;

    /// web -> cmd. `bot` is the bot number (its roclink node address).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WebMsg {
        Drive { bot: u8, drive: Drive },
        Stop { bot: u8 },
        StopAll,
        /// The operator's motor self-test: every motor, or one step
        /// (0-5: motor step/2, forward if even).
        SelfTest { bot: u8, step: Option<u8> },
    }

    impl WebMsg {
        pub fn encode(&self) -> [u8; WEB_MSG_LEN] {
            let mut m = [0u8; WEB_MSG_LEN];
            match *self {
                WebMsg::Drive { bot, drive } => {
                    m[0] = T_DRIVE;
                    m[1] = bot;
                    m[2..5].copy_from_slice(&drive.encode()[..3]);
                }
                WebMsg::Stop { bot } => {
                    m[0] = T_STOP;
                    m[1] = bot;
                }
                WebMsg::StopAll => m[0] = T_STOP_ALL,
                WebMsg::SelfTest { bot, step } => {
                    m[0] = T_SELFTEST;
                    m[1] = bot;
                    m[2] = step.map_or(0, |s| s + 1);
                }
            }
            m
        }

        pub fn decode(m: &[u8; WEB_MSG_LEN]) -> Option<Self> {
            let zero = |r: &[u8]| r.iter().all(|&b| b == 0);
            match m[0] {
                T_DRIVE if zero(&m[5..]) => Some(WebMsg::Drive {
                    bot: m[1],
                    drive: Drive::checked(m[2] as i8, m[3] as i8, m[4] as i8)?,
                }),
                T_STOP if zero(&m[2..]) => Some(WebMsg::Stop { bot: m[1] }),
                T_STOP_ALL if zero(&m[1..]) => Some(WebMsg::StopAll),
                T_SELFTEST if m[2] <= crate::bot::SELFTEST_STEPS && zero(&m[3..]) => Some(WebMsg::SelfTest {
                    bot: m[1],
                    step: m[2].checked_sub(1),
                }),
                _ => None,
            }
        }
    }

    /// cmd -> web.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum CmdMsg {
        Status { bot: u8, status: Status },
        Online { bot: u8 },
        Offline { bot: u8 },
        TestReport { bot: u8, report: TestReport },
    }

    impl CmdMsg {
        /// The whole message's length for a type byte, or None for an unknown type.
        pub fn len_for(t: u8) -> Option<usize> {
            match t {
                T_STATUS => Some(2 + STATUS_LEN),
                T_ONLINE | T_OFFLINE => Some(2),
                T_TEST_REPORT => Some(2 + TEST_REPORT_LEN),
                _ => None,
            }
        }

        pub fn encode(&self) -> Vec<u8> {
            match *self {
                CmdMsg::Status { bot, status } => {
                    let mut v = vec![T_STATUS, bot];
                    v.extend_from_slice(&status.encode());
                    v
                }
                CmdMsg::Online { bot } => vec![T_ONLINE, bot],
                CmdMsg::Offline { bot } => vec![T_OFFLINE, bot],
                CmdMsg::TestReport { bot, report } => {
                    let mut v = vec![T_TEST_REPORT, bot];
                    v.extend_from_slice(&report.encode());
                    v
                }
            }
        }

        pub fn decode(m: &[u8]) -> Option<Self> {
            let t = *m.first()?;
            if m.len() != Self::len_for(t)? {
                return None;
            }
            Some(match t {
                T_STATUS => CmdMsg::Status { bot: m[1], status: Status::decode(&m[2..])? },
                T_ONLINE => CmdMsg::Online { bot: m[1] },
                T_TEST_REPORT => CmdMsg::TestReport { bot: m[1], report: TestReport::decode(&m[2..])? },
                _ => CmdMsg::Offline { bot: m[1] },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::bot::*;
    use super::bot_test::*;
    use super::ipc::*;

    #[test]
    fn drive_matches_firmware_layout() {
        let d = Drive::new(-50, 100, 0);
        assert_eq!(d.encode(), [(-50i8) as u8, 100, 0, 0]);
        assert_eq!(Drive::decode(&d.encode()), Some(d));
        assert_eq!(Drive::new(-128, 127, 5), Drive::checked(-100, 100, 5).unwrap());
        assert_eq!(Drive::decode(&[101, 0, 0, 0]), None);
        assert_eq!(Drive::decode(&[0, 0, 0, 1]), None);
        assert_eq!(Drive::decode(&[0, 0, 0]), None);
    }

    #[test]
    fn status_matches_firmware_layout() {
        // The bytes the firmware's test_encode_status expects.
        let b = [1u8, 3, (-61i8) as u8, 33, 1, 80, (-80i8) as u8, 0];
        let s = Status::decode(&b).unwrap();
        assert_eq!(s.state, BotState::Driving);
        assert_eq!(s.rssi, -61);
        assert_eq!(s.duty, [80, -80, 0]);
        assert_eq!(s.encode(), b);
        assert_eq!(Status::decode(&b[..7]), None);
        let mut v2 = b;
        v2[0] = 2;
        assert_eq!(Status::decode(&v2), None);
        let mut bad_state = b;
        bad_state[1] = 9;
        assert_eq!(Status::decode(&bad_state), None);
        let mut bad_fault = b;
        bad_fault[4] = 0x02;
        assert_eq!(Status::decode(&bad_fault), None);
        let mut bad_duty = b;
        bad_duty[5] = 101;
        assert_eq!(Status::decode(&bad_duty), None);
    }

    #[test]
    fn web_messages_are_strict() {
        let m = WebMsg::Drive { bot: 2, drive: Drive::new(10, -20, 30) };
        assert_eq!(m.encode(), [1, 2, 10, (-20i8) as u8, 30, 0, 0, 0]);
        assert_eq!(WebMsg::decode(&m.encode()), Some(m));
        assert_eq!(WebMsg::decode(&WebMsg::Stop { bot: 3 }.encode()), Some(WebMsg::Stop { bot: 3 }));
        assert_eq!(WebMsg::decode(&WebMsg::StopAll.encode()), Some(WebMsg::StopAll));
        assert_eq!(WebMsg::SelfTest { bot: 2, step: None }.encode(), [4, 2, 0, 0, 0, 0, 0, 0]);
        assert_eq!(WebMsg::decode(&[4, 2, 0, 0, 0, 0, 0, 0]), Some(WebMsg::SelfTest { bot: 2, step: None }));
        assert_eq!(WebMsg::SelfTest { bot: 2, step: Some(5) }.encode(), [4, 2, 6, 0, 0, 0, 0, 0]);
        assert_eq!(WebMsg::decode(&[4, 2, 6, 0, 0, 0, 0, 0]), Some(WebMsg::SelfTest { bot: 2, step: Some(5) }));
        assert_eq!(WebMsg::decode(&[4, 2, 7, 0, 0, 0, 0, 0]), None);
        assert_eq!(crate::bot::selftest_payload(Some(3)), [2, 3]);
        assert_eq!(crate::bot::selftest_payload(None), [1]);
        assert_eq!(WebMsg::decode(&[4, 2, 1, 1, 0, 0, 0, 0]), None); // padding
        assert_eq!(WebMsg::decode(&[1, 2, 101, 0, 0, 0, 0, 0]), None); // out of range
        assert_eq!(WebMsg::decode(&[1, 2, 0, 0, 0, 0, 0, 1]), None); // padding
        assert_eq!(WebMsg::decode(&[2, 2, 0, 0, 0, 0, 1, 0]), None);
        assert_eq!(WebMsg::decode(&[3, 1, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(WebMsg::decode(&[9, 0, 0, 0, 0, 0, 0, 0]), None);
    }

    #[test]
    fn cmd_messages_roundtrip() {
        let s = Status { state: BotState::Idle, rssi: -40, cmd_age_ms: 255, faults: 0, duty: [0, 0, 0] };
        let r = TestReport { run: 9, outcome: TestOutcome::Aborted { why: TestAbort::Drive } };
        for m in [
            CmdMsg::Status { bot: 1, status: s },
            CmdMsg::Online { bot: 2 },
            CmdMsg::Offline { bot: 3 },
            CmdMsg::TestReport { bot: 1, report: r },
        ] {
            let e = m.encode();
            assert_eq!(CmdMsg::len_for(e[0]), Some(e.len()));
            assert_eq!(CmdMsg::decode(&e), Some(m));
        }
        assert_eq!(CmdMsg::len_for(0x01), None);
        assert_eq!(CmdMsg::decode(&[0x82]), None);
        assert_eq!(CmdMsg::decode(&[0x84, 1, 1, 9, 9, 9]), None); // a bad report inside
    }

    #[test]
    fn test_report_matches_firmware_layout() {
        // The bytes the firmware's test_decode_self_test_and_encode_report expects.
        let b = [1u8, 7, 1, 0x41];
        let r = TestReport::decode(&b).unwrap();
        assert_eq!(r, TestReport { run: 7, outcome: TestOutcome::PinFault { pins: 0x41 } });
        assert_eq!(r.encode(), b);
        // Every valid outcome round-trips.
        for (res, det) in [(0, 0), (1, 0x7F), (2, 0), (2, 5), (3, 1), (3, 2), (3, 3), (4, 1), (4, 2), (4, 3)] {
            let b = [1, 1, res, det];
            assert_eq!(TestReport::decode(&b).map(|r| r.encode()), Some(b), "{b:?}");
        }
        // Anything else is dropped.
        for bad in [
            [2, 1, 0, 0],    // version
            [1, 0, 0, 0],    // run 0
            [1, 1, 0, 1],    // passed with a detail
            [1, 1, 1, 0],    // pin fault naming no pin
            [1, 1, 1, 0x80], // a pin that doesn't exist
            [1, 1, 2, 6],    // step 6
            [1, 1, 3, 0],
            [1, 1, 3, 4],
            [1, 1, 4, 4],
            [1, 1, 5, 0],
        ] {
            assert_eq!(TestReport::decode(&bad), None, "{bad:?}");
        }
        assert_eq!(TestReport::decode(&b[..3]), None);
        assert_eq!(BotState::from_u8(6), Some(BotState::Testing));
        assert_eq!(BotState::from_u8(7), None);
    }
}
