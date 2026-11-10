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

pub mod ipc {
    //! omnibot-web <-> omnibot-cmd over a Unix stream socket. Every message has
    //! a fixed size: web -> cmd always [`WEB_MSG_LEN`] bytes; cmd -> web a
    //! type byte whose value fixes the length ([`CmdMsg::len_for`]).

    use crate::bot::{Drive, Status, STATUS_LEN};

    pub const WEB_MSG_LEN: usize = 8;

    const T_DRIVE: u8 = 0x01;
    const T_STOP: u8 = 0x02;
    const T_STOP_ALL: u8 = 0x03;
    const T_STATUS: u8 = 0x81;
    const T_ONLINE: u8 = 0x82;
    const T_OFFLINE: u8 = 0x83;

    /// web -> cmd. `bot` is the bot number (its roclink node address).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WebMsg {
        Drive { bot: u8, drive: Drive },
        Stop { bot: u8 },
        StopAll,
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
    }

    impl CmdMsg {
        /// The whole message's length for a type byte, or None for an unknown type.
        pub fn len_for(t: u8) -> Option<usize> {
            match t {
                T_STATUS => Some(2 + STATUS_LEN),
                T_ONLINE | T_OFFLINE => Some(2),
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
                _ => CmdMsg::Offline { bot: m[1] },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::bot::*;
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
        assert_eq!(WebMsg::decode(&[1, 2, 101, 0, 0, 0, 0, 0]), None); // out of range
        assert_eq!(WebMsg::decode(&[1, 2, 0, 0, 0, 0, 0, 1]), None); // padding
        assert_eq!(WebMsg::decode(&[2, 2, 0, 0, 0, 0, 1, 0]), None);
        assert_eq!(WebMsg::decode(&[3, 1, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(WebMsg::decode(&[9, 0, 0, 0, 0, 0, 0, 0]), None);
    }

    #[test]
    fn cmd_messages_roundtrip() {
        let s = Status { state: BotState::Idle, rssi: -40, cmd_age_ms: 255, faults: 0, duty: [0, 0, 0] };
        for m in [CmdMsg::Status { bot: 1, status: s }, CmdMsg::Online { bot: 2 }, CmdMsg::Offline { bot: 3 }] {
            let e = m.encode();
            assert_eq!(CmdMsg::len_for(e[0]), Some(e.len()));
            assert_eq!(CmdMsg::decode(&e), Some(m));
        }
        assert_eq!(CmdMsg::len_for(0x01), None);
        assert_eq!(CmdMsg::decode(&[0x82]), None);
    }
}
