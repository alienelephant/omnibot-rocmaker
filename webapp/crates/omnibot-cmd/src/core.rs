//! Everything omnibot-cmd decides, with no I/O and no clock of its own: the
//! server feeds it datagrams, web messages and ticks with the current time,
//! and sends what it returns. That keeps it unit-testable against a
//! simulated bot.
//!
//! The only command paths to a bot are here, and they're the allow-list:
//! DRIVE (clamped, rate-limited, only to an online bot), STOP and SELFTEST
//! (each retried until acknowledged). Nothing from the web reaches roclink
//! any other way.

use omnibot_proto::bot::{self, Drive, Status, StopReason};
use omnibot_proto::bot_test::TestReport;
use omnibot_proto::ipc::{CmdMsg, WebMsg};
use roclink::{Gateway, RxKind};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// Faster DRIVEs for one bot are dropped (the web sends about 30 Hz).
pub const DRIVE_MIN_INTERVAL: Duration = Duration::from_millis(15);
/// A STOP or SELFTEST is resent this often until the bot ACKs it...
pub const STOP_RETRY: Duration = Duration::from_millis(100);
/// ...for this long.
pub const STOP_GIVE_UP: Duration = Duration::from_millis(1000);
/// A bot not heard from for this long is offline, and its session ended
/// (the bot itself gives up after 3.5 s and joins again).
pub const SILENCE: Duration = Duration::from_millis(5000);

/// Something for the server to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    Udp(SocketAddr, Vec<u8>),
    Web(CmdMsg),
}

/// A command that's resent until the bot ACKs it: a STOP or a SELFTEST.
/// One per bot: a STOP replaces a SELFTEST still being sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Acked {
    Stop(StopReason),
    SelfTest(Option<u8>), // every motor, or one step
}

impl Acked {
    fn frame(self) -> (u8, Vec<u8>) {
        match self {
            Acked::Stop(reason) => (bot::SCHEMA_STOP, reason.encode().to_vec()),
            Acked::SelfTest(step) => (bot::SCHEMA_SELFTEST, bot::selftest_payload(step)),
        }
    }
}

#[derive(Debug)]
struct PendingStop {
    seq: u8,
    what: Acked,
    deadline: Instant,
    next_try: Instant,
}

#[derive(Debug)]
struct Bot {
    id: u8,
    addr: Option<SocketAddr>, // from its latest *authenticated* frame only
    last_heard: Option<Instant>,
    joined_at: Option<Instant>,
    online: bool,
    seq: u8,
    last_drive: Option<Instant>,
    stop: Option<PendingStop>,
}

impl Bot {
    fn node(&self) -> u16 {
        self.id as u16
    }
    fn next_seq(&mut self) -> u8 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Counters {
    pub refused: u64,  // frames that didn't authenticate (forged, replayed, unknown node)
    pub invalid: u64,  // authentic payloads that aren't a valid STATUS
    pub drives: u64,
    pub drives_dropped: u64,
}

pub struct Core {
    gw: Gateway,
    bots: Vec<Bot>,
    epoch: Instant,
    lifetime: Duration,
    pub counters: Counters,
}

impl Core {
    /// `seed` starts each bot's downlink seq at a different random value.
    pub fn new(gw: Gateway, bot_ids: &[u8], lifetime_s: u32, heartbeat_s: u16, seed: u32, now: Instant) -> Self {
        let bots = bot_ids
            .iter()
            .enumerate()
            .map(|(i, &id)| Bot {
                id,
                addr: None,
                last_heard: None,
                joined_at: None,
                online: false,
                seq: (seed >> ((i % 4) * 8)) as u8 ^ (i as u8).wrapping_mul(97),
                last_drive: None,
                stop: None,
            })
            .collect();
        // Expire a session a few heartbeats after its lifetime.
        let lifetime = Duration::from_secs(lifetime_s as u64 + 3 * heartbeat_s as u64);
        Core { gw, bots, epoch: now, lifetime, counters: Counters::default() }
    }

    fn now_ms(&self, now: Instant) -> u32 {
        now.saturating_duration_since(self.epoch).as_millis() as u32
    }

    fn bot_mut(&mut self, id: u8) -> Option<&mut Bot> {
        self.bots.iter_mut().find(|b| b.id == id)
    }

    /// The online bots, for a web client that just connected.
    pub fn snapshot(&self) -> Vec<Out> {
        self.bots.iter().filter(|b| b.online).map(|b| Out::Web(CmdMsg::Online { bot: b.id })).collect()
    }

    /// A datagram from the bots' side.
    pub fn on_udp(&mut self, frame: &[u8], from: SocketAddr, now: Instant) -> Vec<Out> {
        let now_ms = self.now_ms(now);
        let rx = self.gw.receive(frame, now_ms);
        let mut out = Vec::new();
        if !rx.authentic() {
            self.counters.refused += 1;
            log::debug!("refused a {}-byte frame from {from}: {}", frame.len(), roclink::status_str(rx.status()));
            return out;
        }
        let node = rx.node();
        let Some(id) = u8::try_from(node).ok().filter(|id| self.bots.iter().any(|b| b.id == *id)) else {
            return out; // enrolled in the gateway but not configured: can't happen
        };
        let bot = self.bot_mut(id).expect("checked above");
        bot.addr = Some(from); // authenticated: the bot really is there
        bot.last_heard = Some(now);

        if let Some(reply) = rx.reply() {
            out.push(Out::Udp(from, reply.to_vec()));
        }
        match rx.kind() {
            RxKind::Join => {
                if rx.session_started() {
                    log::info!("bot {id}: session up ({from})");
                    bot.joined_at = Some(now);
                    bot.stop = None;
                    if !bot.online {
                        bot.online = true;
                        out.push(Out::Web(CmdMsg::Online { bot: id }));
                    }
                } else {
                    log::info!("bot {id}: repeated JOIN_REQ, JOIN_ACK resent");
                }
            }
            RxKind::Data => {
                if !bot.online {
                    // An old session we had forgotten? It can't be: no session, no Data.
                    bot.online = true;
                    out.push(Out::Web(CmdMsg::Online { bot: id }));
                }
                if rx.schema() == bot::SCHEMA_STATUS {
                    match Status::decode(rx.payload()) {
                        Some(status) => out.push(Out::Web(CmdMsg::Status { bot: id, status })),
                        None => {
                            self.counters.invalid += 1;
                            log::warn!("bot {id}: malformed STATUS {:02X?}", rx.payload());
                        }
                    }
                } else if rx.schema() == bot::SCHEMA_TEST_REPORT {
                    match TestReport::decode(rx.payload()) {
                        Some(report) => out.push(Out::Web(CmdMsg::TestReport { bot: id, report })),
                        None => {
                            self.counters.invalid += 1;
                            log::warn!("bot {id}: malformed TEST_REPORT {:02X?}", rx.payload());
                        }
                    }
                } else {
                    self.counters.invalid += 1;
                    log::warn!("bot {id}: unexpected schema 0x{:02X}", rx.schema());
                }
            }
            RxKind::Ack => {
                if let Some(s) = bot.stop.as_ref().filter(|s| s.seq == rx.seq()) {
                    log::info!("bot {id}: {:?} acknowledged", s.what);
                    bot.stop = None;
                }
            }
            RxKind::Duplicate | RxKind::Control => {}
            RxKind::Drop => {
                log::info!("bot {id}: authentic frame dropped: {}", roclink::status_str(rx.status()));
            }
        }
        out
    }

    /// A message from omnibot-web (already strictly decoded).
    pub fn on_web(&mut self, msg: WebMsg, now: Instant) -> Vec<Out> {
        match msg {
            WebMsg::Drive { bot, drive } => self.drive(bot, drive, now),
            WebMsg::Stop { bot } => self.begin_stop(bot, StopReason::Unspecified, now),
            WebMsg::StopAll => self.stop_all(StopReason::Operator, now),
            WebMsg::SelfTest { bot, step } => self.begin_acked(bot, Acked::SelfTest(step), now),
        }
    }

    /// omnibot-web disconnected: whatever it was driving stops.
    pub fn on_web_gone(&mut self, now: Instant) -> Vec<Out> {
        log::warn!("web client gone: stopping all bots");
        self.stop_all(StopReason::LeaseEnded, now)
    }

    /// The service is shutting down.
    pub fn on_shutdown(&mut self, now: Instant) -> Vec<Out> {
        self.stop_all(StopReason::Shutdown, now)
    }

    fn drive(&mut self, id: u8, drive: Drive, now: Instant) -> Vec<Out> {
        // Clamp again: the web app is not trusted to have done it.
        let drive = Drive::new(drive.vx(), drive.vy(), drive.w());
        let Some(bot) = self.bot_mut(id) else {
            log::warn!("DRIVE for unknown bot {id}");
            return Vec::new();
        };
        let (Some(addr), true) = (bot.addr, bot.online) else { return Vec::new() };
        if bot.last_drive.is_some_and(|t| now.saturating_duration_since(t) < DRIVE_MIN_INTERVAL) {
            self.counters.drives_dropped += 1;
            return Vec::new();
        }
        bot.last_drive = Some(now);
        bot.stop = None; // driving again supersedes a STOP still being retried
        let seq = bot.next_seq();
        let node = bot.node();
        match self.gw.downlink(node, bot::SCHEMA_DRIVE, &drive.encode(), false, seq) {
            Ok(frame) => {
                self.counters.drives += 1;
                vec![Out::Udp(addr, frame)]
            }
            Err(e) => {
                log::debug!("bot {id}: no DRIVE: {e}"); // no binding yet: its first STATUS is on the way
                Vec::new()
            }
        }
    }

    fn begin_stop(&mut self, id: u8, reason: StopReason, now: Instant) -> Vec<Out> {
        self.begin_acked(id, Acked::Stop(reason), now)
    }

    /// Starts sending a STOP or SELFTEST, replacing whatever was being sent.
    /// (The web app checks that nobody is driving a bot it tests.)
    fn begin_acked(&mut self, id: u8, what: Acked, now: Instant) -> Vec<Out> {
        let active = self.gw.session_active(id as u16);
        let Some(bot) = self.bot_mut(id) else {
            log::warn!("{what:?} for unknown bot {id}");
            return Vec::new();
        };
        if !active {
            return Vec::new(); // no session: its motors are already unauthorized, and it can't test
        }
        let seq = bot.next_seq();
        bot.stop = Some(PendingStop { seq, what, deadline: now + STOP_GIVE_UP, next_try: now });
        log::info!("bot {id}: {what:?}");
        self.send_stops(now)
    }

    fn stop_all(&mut self, reason: StopReason, now: Instant) -> Vec<Out> {
        let ids: Vec<u8> = self.bots.iter().map(|b| b.id).collect();
        ids.into_iter().flat_map(|id| self.begin_stop(id, reason, now)).collect()
    }

    /// (Re)sends every STOP or SELFTEST that is due, each sealed afresh with
    /// its own seq (so the bot acts once), bound to the bot's latest STATUS.
    fn send_stops(&mut self, now: Instant) -> Vec<Out> {
        let mut out = Vec::new();
        for i in 0..self.bots.len() {
            let (node, seq, what, addr) = {
                let b = &mut self.bots[i];
                let (node, bot_addr) = (b.node(), b.addr);
                let Some(s) = b.stop.as_mut() else { continue };
                if now >= s.deadline {
                    match s.what {
                        Acked::Stop(_) => log::warn!("bot {}: STOP never acknowledged (its deadman stops it anyway)", b.id),
                        Acked::SelfTest(_) => log::warn!("bot {}: SELFTEST never acknowledged", b.id),
                    }
                    b.stop = None;
                    continue;
                }
                if now < s.next_try {
                    continue;
                }
                s.next_try = now + STOP_RETRY;
                let Some(addr) = bot_addr else { continue };
                (node, s.seq, s.what, addr)
            };
            let (schema, payload) = what.frame();
            if let Ok(frame) = self.gw.downlink(node, schema, &payload, true, seq) {
                out.push(Out::Udp(addr, frame));
            }
        }
        out
    }

    /// Call regularly (every 50 ms or so): STOP retries, silence and lifetimes.
    pub fn tick(&mut self, now: Instant) -> Vec<Out> {
        let mut out = self.send_stops(now);
        for i in 0..self.bots.len() {
            let node = self.bots[i].node();
            let active = self.gw.session_active(node);
            let b = &mut self.bots[i];
            let silent = b.last_heard.is_none_or(|t| now.saturating_duration_since(t) >= SILENCE);
            let expired = b.joined_at.is_some_and(|t| now.saturating_duration_since(t) >= self.lifetime);
            if active && (silent || expired) {
                log::info!("bot {}: session ended ({})", b.id, if expired { "lifetime" } else { "silent" });
                self.gw.session_end(node);
            }
            let b = &mut self.bots[i];
            if b.online && (silent || expired || !active) {
                b.online = false;
                b.joined_at = None;
                b.stop = None;
                out.push(Out::Web(CmdMsg::Offline { bot: b.id }));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omnibot_proto::bot::BotState;
    use roclink::Node;

    const NET: u8 = 0x4F;
    const GW: u16 = 0xFF01;
    const KEY1: [u8; 16] = [
        0xD1, 0x58, 0xB5, 0xF4, 0xB0, 0x78, 0xCE, 0x56, 0xDA, 0xFB, 0x6F, 0x3D, 0x64, 0xB0, 0x0E, 0xDF,
    ];
    const KEY2: [u8; 16] = [
        0xB0, 0x3C, 0xA6, 0xE8, 0x50, 0xAC, 0x81, 0xD8, 0x05, 0x2D, 0xAB, 0xE3, 0x24, 0x3D, 0x0B, 0xF4,
    ];

    fn addr() -> SocketAddr {
        "10.42.1.50:3335".parse().unwrap()
    }

    fn core(t0: Instant) -> Core {
        let mut gw = Gateway::new(NET, GW, 3600, 10, Box::new(|_| true)).unwrap();
        gw.enroll(1, &KEY1, 0).unwrap();
        gw.enroll(2, &KEY2, 0).unwrap();
        gw.start(7).unwrap();
        Core::new(gw, &[1, 2], 3600, 10, 0x1234_5678, t0)
    }

    fn status_bytes() -> Vec<u8> {
        Status { state: BotState::Idle, rssi: -50, cmd_age_ms: 255, faults: 0, duty: [0; 3] }.encode().to_vec()
    }

    /// A bot that has joined and sent its first STATUS.
    fn online_bot(c: &mut Core, t: Instant) -> Node {
        let mut n = Node::new(NET, 1, GW, &KEY1, 0, 10, 3).unwrap();
        let out = c.on_udp(&n.join().unwrap(), addr(), t);
        let Out::Udp(to, ack) = &out[0] else { panic!("{out:?}") };
        assert_eq!(*to, addr());
        assert!(out.contains(&Out::Web(CmdMsg::Online { bot: 1 })));
        assert_eq!(n.receive(ack).kind(), RxKind::Join);
        let out = c.on_udp(&n.data(bot::SCHEMA_STATUS, &status_bytes(), false).unwrap(), addr(), t);
        assert!(matches!(out[0], Out::Web(CmdMsg::Status { bot: 1, .. })));
        n
    }

    fn only_udp(out: &[Out]) -> &[u8] {
        match out {
            [Out::Udp(_, f)] => f,
            _ => panic!("expected one datagram: {out:?}"),
        }
    }

    #[test]
    fn drive_reaches_the_bot() {
        let t = Instant::now();
        let mut c = core(t);
        let mut n = online_bot(&mut c, t);
        let out = c.on_web(WebMsg::Drive { bot: 1, drive: Drive::new(0, 80, -20) }, t);
        let rx = n.receive(only_udp(&out));
        assert_eq!(rx.kind(), RxKind::Data);
        assert_eq!(rx.schema(), bot::SCHEMA_DRIVE);
        assert_eq!(Drive::decode(rx.payload()), Some(Drive::new(0, 80, -20)));
    }

    #[test]
    fn drives_are_rate_limited_and_only_to_online_bots() {
        let t = Instant::now();
        let mut c = core(t);
        // Bot 2 never joined; bot 9 doesn't exist.
        assert!(c.on_web(WebMsg::Drive { bot: 2, drive: Drive::default() }, t).is_empty());
        assert!(c.on_web(WebMsg::Drive { bot: 9, drive: Drive::default() }, t).is_empty());
        let _n = online_bot(&mut c, t);
        assert_eq!(c.on_web(WebMsg::Drive { bot: 1, drive: Drive::default() }, t).len(), 1);
        assert!(c.on_web(WebMsg::Drive { bot: 1, drive: Drive::default() }, t + Duration::from_millis(5)).is_empty());
        assert_eq!(c.on_web(WebMsg::Drive { bot: 1, drive: Drive::default() }, t + Duration::from_millis(20)).len(), 1);
        assert_eq!(c.counters.drives_dropped, 1);
    }

    #[test]
    fn stop_is_retried_until_acked() {
        let t = Instant::now();
        let mut c = core(t);
        let mut n = online_bot(&mut c, t);
        let first = c.on_web(WebMsg::Stop { bot: 1 }, t);
        let f1 = only_udp(&first).to_vec();
        // Lost. 100 ms later it goes again (resealed: different bytes, same seq).
        assert!(c.tick(t + Duration::from_millis(50)).is_empty());
        let again = c.tick(t + Duration::from_millis(100));
        let f2 = only_udp(&again).to_vec();
        assert_ne!(f1, f2);
        let rx = n.receive(&f2);
        assert_eq!(rx.schema(), bot::SCHEMA_STOP);
        let ack = rx.reply().expect("STOP asks for an ACK").to_vec();
        c.on_udp(&ack, addr(), t + Duration::from_millis(110));
        assert!(c.tick(t + Duration::from_millis(300)).is_empty()); // acknowledged: no more retries
    }

    #[test]
    fn unacked_stop_gives_up() {
        let t = Instant::now();
        let mut c = core(t);
        let mut n = online_bot(&mut c, t);
        c.on_web(WebMsg::StopAll, t);
        let mut sent = 1;
        for ms in (50..=1500).step_by(50) {
            let now = t + Duration::from_millis(ms);
            if ms % 500 == 0 {
                // keep the bot alive so it isn't taken offline meanwhile
                c.on_udp(&n.data(bot::SCHEMA_STATUS, &status_bytes(), false).unwrap(), addr(), now);
            }
            sent += c.tick(now).iter().filter(|o| matches!(o, Out::Udp(..))).count();
        }
        assert_eq!(sent, 10); // 0, 100, ..., 900 ms
    }

    #[test]
    fn web_gone_stops_everything() {
        let t = Instant::now();
        let mut c = core(t);
        let mut n = online_bot(&mut c, t);
        let out = c.on_web_gone(t);
        let rx = n.receive(only_udp(&out));
        assert_eq!(rx.schema(), bot::SCHEMA_STOP);
        assert_eq!(rx.payload(), &[StopReason::LeaseEnded as u8]);
    }

    #[test]
    fn silence_takes_a_bot_offline() {
        let t = Instant::now();
        let mut c = core(t);
        let _n = online_bot(&mut c, t);
        assert!(c.tick(t + Duration::from_millis(4900)).is_empty());
        let out = c.tick(t + SILENCE);
        assert_eq!(out, vec![Out::Web(CmdMsg::Offline { bot: 1 })]);
        // Its session is gone: no more DRIVEs until it joins again.
        assert!(c.on_web(WebMsg::Drive { bot: 1, drive: Drive::default() }, t + SILENCE).is_empty());
        assert!(c.snapshot().is_empty());
    }

    #[test]
    fn forged_and_foreign_frames_change_nothing() {
        let t = Instant::now();
        let mut c = core(t);
        let mut n = online_bot(&mut c, t);
        let mut f = n.data(bot::SCHEMA_STATUS, &status_bytes(), false).unwrap();
        let last = f.len() - 1;
        f[last] ^= 0x80;
        let evil: SocketAddr = "10.42.1.66:9999".parse().unwrap();
        assert!(c.on_udp(&f, evil, t).is_empty());
        assert_eq!(c.counters.refused, 1);
        // The bot's address didn't move to the forger's.
        let out = c.on_web(WebMsg::Drive { bot: 1, drive: Drive::default() }, t);
        assert!(matches!(&out[0], Out::Udp(a, _) if *a == addr()));
        // An unknown node's JOIN.
        let mut other = Node::new(NET, 7, GW, &KEY1, 0, 1, 1).unwrap();
        assert!(c.on_udp(&other.join().unwrap(), evil, t).is_empty());
    }

    #[test]
    fn selftest_is_retried_until_acked() {
        let t = Instant::now();
        let mut c = core(t);
        // No session: nothing is sent.
        assert!(c.on_web(WebMsg::SelfTest { bot: 1, step: None }, t).is_empty());
        let mut n = online_bot(&mut c, t);
        let first = c.on_web(WebMsg::SelfTest { bot: 1, step: None }, t);
        let rx = n.receive(only_udp(&first));
        assert_eq!(rx.schema(), bot::SCHEMA_SELFTEST);
        assert_eq!(rx.payload(), &bot::SELFTEST_MOTORS);
        let ack = rx.reply().expect("SELFTEST asks for an ACK").to_vec();
        let again = c.tick(t + Duration::from_millis(100)); // the ACK hasn't arrived yet
        assert_eq!(n.receive(only_udp(&again)).kind(), RxKind::Duplicate); // same seq: the bot starts once
        c.on_udp(&ack, addr(), t + Duration::from_millis(110));
        assert!(c.tick(t + Duration::from_millis(300)).is_empty());
    }

    #[test]
    fn selftest_one_wheel_names_the_step() {
        let t = Instant::now();
        let mut c = core(t);
        let mut n = online_bot(&mut c, t);
        let out = c.on_web(WebMsg::SelfTest { bot: 1, step: Some(4) }, t);
        let rx = n.receive(only_udp(&out));
        assert_eq!(rx.schema(), bot::SCHEMA_SELFTEST);
        assert_eq!(rx.payload(), &[bot::SELFTEST_WHEEL, 4]);
    }

    #[test]
    fn stop_replaces_a_pending_selftest() {
        let t = Instant::now();
        let mut c = core(t);
        let mut n = online_bot(&mut c, t);
        c.on_web(WebMsg::SelfTest { bot: 1, step: None }, t); // lost
        let out = c.on_web(WebMsg::Stop { bot: 1 }, t + Duration::from_millis(10));
        assert_eq!(n.receive(only_udp(&out)).schema(), bot::SCHEMA_STOP);
        let retry = c.tick(t + Duration::from_millis(110));
        assert_eq!(n.receive(only_udp(&retry)).schema(), bot::SCHEMA_STOP, "the SELFTEST isn't sent again");
    }

    #[test]
    fn test_reports_reach_the_web() {
        use omnibot_proto::bot_test::TestOutcome;
        let t = Instant::now();
        let mut c = core(t);
        let mut n = online_bot(&mut c, t);
        let report = TestReport { run: 3, outcome: TestOutcome::DriverFault { step: 4 } };
        let out = c.on_udp(&n.data(bot::SCHEMA_TEST_REPORT, &report.encode(), false).unwrap(), addr(), t);
        assert_eq!(out, vec![Out::Web(CmdMsg::TestReport { bot: 1, report })]);
        // A malformed one is counted and dropped.
        assert!(c.on_udp(&n.data(bot::SCHEMA_TEST_REPORT, &[1, 3, 9, 9], false).unwrap(), addr(), t).is_empty());
        assert_eq!(c.counters.invalid, 1);
    }

    #[test]
    fn a_new_web_client_learns_who_is_online() {
        let t = Instant::now();
        let mut c = core(t);
        assert!(c.snapshot().is_empty());
        let _n = online_bot(&mut c, t);
        assert_eq!(c.snapshot(), vec![Out::Web(CmdMsg::Online { bot: 1 })]);
    }
}
