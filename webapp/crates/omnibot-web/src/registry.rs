//! Who may drive what (docs/ARCHITECTURE.md sections 3.3 and 3.6): each bot's
//! request, its lease, and whether it's open. Pure and clock-free: the caller
//! passes `now`, so every rule is unit-tested.
//!
//! - A phone asks for a bot. If the operator has set the bot **open**, the
//!   lease starts at once; otherwise the request waits (one per bot) until the
//!   operator allows or denies it, or `request_ttl` passes.
//! - A lease ties one session token to one bot. It ends after `idle` with no
//!   input, after `max_drive` (0 = no limit), on release, or by the operator.
//! - One bot per session: a session's request or lease moves when it asks
//!   for another bot. Tokens are always ours (a cookie we never issued gets a
//!   fresh one).
//! - At most `requests_per_min` requests in all, so nobody floods the operator.
//! - The operator's motor self-test runs only on an online bot nobody is
//!   driving, and nobody can start driving a bot while it's being tested.

use omnibot_proto::bot::{BotState, Status};
use omnibot_proto::bot_test::{TestAbort, TestOutcome, TestRefusal, TestReport};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Limits {
    pub idle: Duration,
    pub max_drive: Duration,
    /// A request nobody answers is dropped after this.
    pub request_ttl: Duration,
    /// Requests in all, per minute.
    pub requests_per_min: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            idle: Duration::from_secs(60),
            max_drive: Duration::from_secs(600),
            request_ttl: Duration::from_secs(60),
            requests_per_min: 30,
        }
    }
}

/// How long a phone is told its request was denied or went unanswered.
pub const ANSWER_SHOWN: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestError {
    UnknownBot,
    Offline,
    Busy,    // someone is driving it
    Waiting, // someone else's request is waiting
    Testing,
    TooMany,
}

/// What a request got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Granted {
    /// The bot is yours (it's open, or already was).
    Lease,
    /// Waiting for the operator, with this ticket number.
    Waiting(u16),
}

/// Why the operator's allow didn't start a lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllowError {
    UnknownBot,
    NoRequest,
    Offline,
    Testing,
}

/// Why the operator's self-test can't start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestError {
    UnknownBot,
    Offline,
    Leased,
    Running,
}

/// From asking for a self-test until the bot reports it's testing (or why
/// not): requests wait, and after this with no word from the bot, it's "no answer".
pub const TEST_START_WINDOW: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Released,
    Idle,
    MaxTime,
    Operator,
    Replaced, // the same session got another bot
}

/// A session token: 32 random bytes, hex.
pub type Token = String;

pub type Rng = Box<dyn FnMut() -> u32 + Send>;

/// The OS random generator.
pub fn os_rng() -> Rng {
    Box::new(|| {
        let mut b = [0u8; 4];
        getrandom::getrandom(&mut b).expect("the OS random generator");
        u32::from_le_bytes(b)
    })
}

struct Lease {
    token: Token,
    started: Instant,
    last_input: Instant,
}

struct Pending {
    token: Token,
    ticket: u16,
    at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Denied,
    Expired,
}

struct Bot {
    id: u8,
    name: String,
    online: bool,
    status: Option<Status>,
    open: bool,
    lease: Option<Lease>,
    request: Option<Pending>,
    answer: Option<(Token, Answer, Instant)>, // the last request that was turned down, for its phone
    test_asked: Option<Instant>, // a self-test was asked for, and no report has come since
    test_report: Option<(TestReport, Instant)>,
    test_step: Option<u8>, // the last test asked for: one step (0-5), or None for every motor
}

/// What a visitor sees of a bot.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BotView {
    pub id: u8,
    pub name: String,
    pub online: bool,
    /// Nobody is driving it, and no one else's request is waiting.
    pub free: bool,
    /// Open: asking gets it at once.
    pub open: bool,
    /// You're driving it.
    pub mine: bool,
    /// Your request is waiting: its ticket number.
    pub ticket: Option<u16>,
    /// Your last request: "denied", or "expired" (nobody answered).
    pub answer: Option<&'static str>,
}

/// What the operator sees.
#[derive(Debug, Clone, serde::Serialize)]
pub struct OpView {
    pub id: u8,
    pub name: String,
    pub online: bool,
    pub state: Option<String>,
    pub rssi: Option<i8>,
    pub open: bool,
    /// A phone is asking for it.
    pub request: Option<RequestView>,
    pub leased: bool,
    pub lease_idle_s: Option<u64>,
    pub lease_left_s: Option<u64>,
    /// What each motor is driven at (-100..100): during a self-test, the step.
    pub duty: Option<[i8; 3]>,
    /// A motor driver reported a fault (FAULT low) within the last 2 s.
    pub fault: bool,
    pub testing: bool,
    pub test: Option<TestView>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RequestView {
    pub ticket: u16,
    pub age_s: u64,
}

/// The last self-test, for the operator page.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TestView {
    /// passed, pin_fault, driver_fault, aborted, refused, or no_answer
    pub outcome: &'static str,
    /// pin_fault: bit i = motor pin i (motor i/2, IN1 if even); bit 6 = FAULT low
    pub pins: Option<u8>,
    /// driver_fault: the step (0-5: motor step/2, forward if even)
    pub step: Option<u8>,
    /// aborted: stop, session_lost, drive; refused: busy, fault, not_authorized
    pub why: Option<&'static str>,
    /// The test was one step on its own (an operator's wheel button): which
    pub only: Option<u8>,
    pub age_s: u64,
}

fn test_view(o: TestOutcome, age_s: u64) -> TestView {
    let v = |outcome| TestView { outcome, pins: None, step: None, why: None, only: None, age_s };
    match o {
        TestOutcome::Passed => v("passed"),
        TestOutcome::PinFault { pins } => TestView { pins: Some(pins), ..v("pin_fault") },
        TestOutcome::DriverFault { step } => TestView { step: Some(step), ..v("driver_fault") },
        TestOutcome::Aborted { why } => TestView {
            why: Some(match why {
                TestAbort::Stop => "stop",
                TestAbort::SessionLost => "session_lost",
                TestAbort::Drive => "drive",
            }),
            ..v("aborted")
        },
        TestOutcome::Refused { why } => TestView {
            why: Some(match why {
                TestRefusal::Busy => "busy",
                TestRefusal::Fault => "fault",
                TestRefusal::NotAuthorized => "not_authorized",
            }),
            ..v("refused")
        },
    }
}

/// The leases and requests are the only record of sessions: a token is valid
/// while a bot's lease or request holds it (at most 16 bots, so a scan is
/// cheap, and it's constant-time).
pub struct Registry {
    bots: Vec<Bot>,
    requests: VecDeque<Instant>, // every request in the last minute
    next_ticket: u16,
    limits: Limits,
    rng: Rng,
}

fn secs(d: Duration) -> u64 {
    d.as_secs()
}

impl Registry {
    pub fn new(bots: &[(u8, String)], limits: Limits, mut rng: Rng, _now: Instant) -> Self {
        let bots = bots
            .iter()
            .map(|(id, name)| Bot {
                id: *id,
                name: name.clone(),
                online: false,
                status: None,
                open: false,
                lease: None,
                request: None,
                answer: None,
                test_asked: None,
                test_step: None,
                test_report: None,
            })
            .collect();
        let next_ticket = (rng() % 900) as u16 + 100;
        Registry { bots, requests: VecDeque::new(), next_ticket, limits, rng }
    }

    fn bot(&self, id: u8) -> Option<&Bot> {
        self.bots.iter().find(|b| b.id == id)
    }
    fn bot_mut(&mut self, id: u8) -> Option<&mut Bot> {
        self.bots.iter_mut().find(|b| b.id == id)
    }

    /// The bot is running its self-test, or one was just asked for.
    fn testing(b: &Bot, now: Instant) -> bool {
        b.status.is_some_and(|s| s.state == BotState::Testing)
            || b.test_asked.is_some_and(|t| now.saturating_duration_since(t) < TEST_START_WINDOW)
    }

    fn token(&mut self) -> Token {
        (0..8).map(|_| format!("{:08x}", (self.rng)())).collect()
    }

    /// Ticket numbers run 100-999, so they're easy to read out.
    fn ticket(&mut self) -> u16 {
        let t = self.next_ticket;
        self.next_ticket = if t >= 999 { 100 } else { t + 1 };
        t
    }

    /// A token we issued that still holds a lease or a request.
    fn known(&self, token: &str) -> bool {
        self.bots.iter().any(|b| {
            b.lease.as_ref().is_some_and(|l| tok_eq(&l.token, token)) || b.request.as_ref().is_some_and(|p| tok_eq(&p.token, token))
        })
    }

    /// Ends a bot's lease (and so its session).
    fn end_lease(&mut self, id: u8) -> bool {
        self.bot_mut(id).is_some_and(|b| b.lease.take().is_some())
    }

    /// Gives bot `id` to `token`: its lease on any other bot ends, and any
    /// other request it has is dropped.
    fn grant(&mut self, id: u8, token: Token, now: Instant) -> Vec<(u8, EndReason)> {
        let mut ended = Vec::new();
        if let Some(other) = self.validate(&token).filter(|&o| o != id) {
            if self.end_lease(other) {
                ended.push((other, EndReason::Replaced));
            }
        }
        for b in &mut self.bots {
            if b.request.as_ref().is_some_and(|p| tok_eq(&p.token, &token)) {
                b.request = None;
            }
        }
        let b = self.bot_mut(id).expect("checked by the caller");
        b.lease = Some(Lease { token, started: now, last_input: now });
        ended
    }

    /// A phone asks for bot `id`. `current` is its session token, if any: it's
    /// kept when it's one of ours, so a session keeps its lease while it waits
    /// for another bot. Returns the session's token, what it got, and any lease
    /// that ended (one bot per session).
    pub fn request(&mut self, id: u8, current: Option<&str>, now: Instant) -> Result<(Token, Granted, Vec<(u8, EndReason)>), RequestError> {
        let mine = |t: &str| current.is_some_and(|c| tok_eq(t, c));
        let b = self.bot(id).ok_or(RequestError::UnknownBot)?;
        if let Some(l) = b.lease.as_ref().filter(|l| mine(&l.token)) {
            return Ok((l.token.clone(), Granted::Lease, Vec::new())); // already yours
        }
        if let Some(p) = b.request.as_ref().filter(|p| mine(&p.token)) {
            return Ok((p.token.clone(), Granted::Waiting(p.ticket), Vec::new())); // already asked
        }
        if b.lease.is_some() {
            return Err(RequestError::Busy);
        }
        if b.request.is_some() {
            return Err(RequestError::Waiting);
        }
        if !b.online {
            return Err(RequestError::Offline);
        }
        if Self::testing(b, now) {
            return Err(RequestError::Testing);
        }
        let open = b.open;
        self.requests.retain(|t| now.saturating_duration_since(*t) < Duration::from_secs(60));
        if self.requests.len() >= self.limits.requests_per_min {
            return Err(RequestError::TooMany);
        }
        self.requests.push_back(now);

        let token = match current.filter(|c| self.known(c)) {
            Some(c) => c.to_owned(),
            None => self.token(),
        };
        if open {
            let ended = self.grant(id, token.clone(), now);
            return Ok((token, Granted::Lease, ended));
        }
        // One request per session: asking for this bot drops one for another.
        for b in &mut self.bots {
            if b.request.as_ref().is_some_and(|p| tok_eq(&p.token, &token)) {
                b.request = None;
            }
        }
        let ticket = self.ticket();
        let b = self.bot_mut(id).expect("found above");
        b.request = Some(Pending { token: token.clone(), ticket, at: now });
        if b.answer.as_ref().is_some_and(|(t, _, _)| tok_eq(t, &token)) {
            b.answer = None;
        }
        Ok((token, Granted::Waiting(ticket), Vec::new()))
    }

    /// The phone gives up waiting. Returns the bot it was waiting for.
    pub fn cancel(&mut self, token: &str) -> Option<u8> {
        let b = self.bots.iter_mut().find(|b| b.request.as_ref().is_some_and(|p| tok_eq(&p.token, token)))?;
        b.request = None;
        Some(b.id)
    }

    /// The bot this token holds a lease on.
    pub fn validate(&self, token: &str) -> Option<u8> {
        self.bots.iter().find(|b| b.lease.as_ref().is_some_and(|l| tok_eq(&l.token, token))).map(|b| b.id)
    }

    /// The token holds a lease or a request (for the fuzzer's checks).
    #[cfg(any(test, feature = "fuzz"))]
    pub fn holds(&self, token: &str) -> bool {
        self.known(token)
    }

    /// The rules every state must keep (checked by the fuzzer and the tests).
    #[cfg(any(test, feature = "fuzz"))]
    pub fn check(&self) {
        let unique = |mut v: Vec<&str>, what: &str| {
            let n = v.len();
            v.sort_unstable();
            v.dedup();
            assert_eq!(v.len(), n, "one token holds two {what}");
        };
        unique(self.bots.iter().filter_map(|b| b.lease.as_ref()).map(|l| l.token.as_str()).collect(), "leases");
        unique(self.bots.iter().filter_map(|b| b.request.as_ref()).map(|p| p.token.as_str()).collect(), "requests");
        let well_formed = |t: &str| t.len() == 64 && t.bytes().all(|c| c.is_ascii_hexdigit());
        for b in &self.bots {
            if let Some(l) = &b.lease {
                assert!(well_formed(&l.token), "bot {}: token", b.id);
                assert_eq!(self.validate(&l.token), Some(b.id));
                assert!(b.request.is_none(), "bot {}: a request for a leased bot", b.id);
            }
            if let Some(p) = &b.request {
                assert!(well_formed(&p.token), "bot {}: request token", b.id);
                assert!((100..=999).contains(&p.ticket), "bot {}: ticket {}", b.id, p.ticket);
            }
        }
    }

    /// Input from the lease holder: keeps the lease from going idle.
    pub fn touch(&mut self, token: &str, now: Instant) -> Option<u8> {
        let id = self.validate(token)?;
        if let Some(l) = self.bot_mut(id).and_then(|b| b.lease.as_mut()) {
            l.last_input = now;
        }
        Some(id)
    }

    /// The session leaves: its lease ends and its request is dropped.
    /// Returns the bot whose lease ended.
    pub fn release(&mut self, token: &str, _now: Instant) -> Option<u8> {
        self.cancel(token);
        let id = self.validate(token)?;
        self.end_lease(id).then_some(id)
    }

    /// Ends idle and over-time leases and drops unanswered requests. Call every second.
    pub fn expire(&mut self, now: Instant) -> Vec<(u8, EndReason)> {
        let mut ended = Vec::new();
        let (idle, max, ttl) = (self.limits.idle, self.limits.max_drive, self.limits.request_ttl);
        for b in &mut self.bots {
            let reason = b.lease.as_ref().and_then(|l| {
                if now.saturating_duration_since(l.last_input) >= idle {
                    Some(EndReason::Idle)
                } else if !max.is_zero() && now.saturating_duration_since(l.started) >= max {
                    Some(EndReason::MaxTime)
                } else {
                    None
                }
            });
            if let Some(r) = reason {
                b.lease = None;
                ended.push((b.id, r));
            }
            if b.request.as_ref().is_some_and(|p| now.saturating_duration_since(p.at) >= ttl) {
                let p = b.request.take().expect("checked");
                b.answer = Some((p.token, Answer::Expired, now));
            }
            if b.answer.as_ref().is_some_and(|(_, _, at)| now.saturating_duration_since(*at) >= ANSWER_SHOWN) {
                b.answer = None;
            }
        }
        ended
    }

    pub fn set_online(&mut self, id: u8, online: bool) {
        if let Some(b) = self.bot_mut(id) {
            b.online = online;
            if !online {
                b.status = None;
                b.test_asked = None;
            }
        }
    }

    /// A self-test result from the bot. The bot sends each a few times:
    /// repeats (the same `run`) change nothing.
    pub fn set_test_report(&mut self, id: u8, report: TestReport, now: Instant) {
        if let Some(b) = self.bot_mut(id) {
            if b.test_report.is_some_and(|(r, _)| r.run == report.run) {
                return;
            }
            b.test_asked = None;
            b.test_report = Some((report, now));
        }
    }

    pub fn set_status(&mut self, id: u8, status: Status) {
        if let Some(b) = self.bot_mut(id) {
            b.online = true;
            b.status = Some(status);
        }
    }

    pub fn set_all_offline(&mut self) {
        for b in &mut self.bots {
            b.online = false;
            b.status = None;
            b.test_asked = None;
        }
    }

    pub fn online(&self, id: u8) -> bool {
        self.bot(id).is_some_and(|b| b.online)
    }

    pub fn status(&self, id: u8) -> Option<Status> {
        self.bot(id).and_then(|b| b.status)
    }

    pub fn views(&self, token: Option<&str>) -> Vec<BotView> {
        let mine = |t: &str| token.is_some_and(|c| tok_eq(t, c));
        self.bots
            .iter()
            .map(|b| {
                let my_request = b.request.as_ref().filter(|p| mine(&p.token));
                BotView {
                    id: b.id,
                    name: b.name.clone(),
                    online: b.online,
                    free: b.lease.is_none() && (b.request.is_none() || my_request.is_some()),
                    open: b.open,
                    mine: b.lease.as_ref().is_some_and(|l| mine(&l.token)),
                    ticket: my_request.map(|p| p.ticket),
                    answer: b.answer.as_ref().filter(|(t, _, _)| mine(t)).map(|(_, a, _)| match a {
                        Answer::Denied => "denied",
                        Answer::Expired => "expired",
                    }),
                }
            })
            .collect()
    }

    // ------------------------------------------------------------ operator

    pub fn op_views(&self, now: Instant) -> Vec<OpView> {
        let l = &self.limits;
        self.bots
            .iter()
            .map(|b| OpView {
                id: b.id,
                name: b.name.clone(),
                online: b.online,
                state: b.status.map(|s| format!("{:?}", s.state)),
                rssi: b.status.map(|s| s.rssi),
                open: b.open,
                request: b.request.as_ref().map(|p| RequestView { ticket: p.ticket, age_s: secs(now.saturating_duration_since(p.at)) }),
                leased: b.lease.is_some(),
                lease_idle_s: b.lease.as_ref().map(|x| secs(now.saturating_duration_since(x.last_input))),
                lease_left_s: b.lease.as_ref().filter(|_| !l.max_drive.is_zero()).map(|x| secs(l.max_drive.saturating_sub(now.saturating_duration_since(x.started)))),
                duty: b.status.map(|s| s.duty),
                fault: b.status.is_some_and(|s| s.faults & omnibot_proto::bot::FAULT_DRIVER != 0),
                testing: Self::testing(b, now),
                test: if Self::testing(b, now) {
                    None
                } else if let Some(t) = b.test_asked {
                    // Asked, and no word since: the SELFTEST or every copy of its report was lost.
                    Some(TestView { outcome: "no_answer", pins: None, step: None, why: None, only: b.test_step, age_s: secs(now.saturating_duration_since(t)) })
                } else {
                    b.test_report.map(|(r, at)| TestView { only: b.test_step, ..test_view(r.outcome, secs(now.saturating_duration_since(at))) })
                },
            })
            .collect()
    }

    /// The operator lets the waiting phone drive. Returns any lease that
    /// ended (that session's lease on another bot).
    pub fn op_allow(&mut self, id: u8, now: Instant) -> Result<Vec<(u8, EndReason)>, AllowError> {
        let b = self.bot_mut(id).ok_or(AllowError::UnknownBot)?;
        if b.request.is_none() {
            return Err(AllowError::NoRequest);
        }
        if !b.online {
            return Err(AllowError::Offline);
        }
        if Self::testing(b, now) {
            return Err(AllowError::Testing);
        }
        let p = b.request.take().expect("checked");
        Ok(self.grant(id, p.token, now))
    }

    /// The operator turns the waiting phone down. False if nobody was waiting.
    pub fn op_deny(&mut self, id: u8, now: Instant) -> bool {
        let Some(b) = self.bot_mut(id) else { return false };
        let Some(p) = b.request.take() else { return false };
        b.answer = Some((p.token, Answer::Denied, now));
        true
    }

    /// Open: phones get the bot without asking. Not kept across restarts.
    /// False for an unknown bot.
    pub fn op_set_open(&mut self, id: u8, open: bool) -> bool {
        let Some(b) = self.bot_mut(id) else { return false };
        b.open = open;
        true
    }

    /// The operator asks for a motor self-test: only on an online bot that
    /// nobody is driving, and not while one runs. `step` runs one motor in
    /// one direction (0-5) instead of all. The caller sends SELFTEST.
    pub fn op_self_test(&mut self, id: u8, step: Option<u8>, now: Instant) -> Result<(), TestError> {
        let b = self.bot_mut(id).ok_or(TestError::UnknownBot)?;
        if !b.online {
            return Err(TestError::Offline);
        }
        if b.lease.is_some() {
            return Err(TestError::Leased);
        }
        if Self::testing(b, now) {
            return Err(TestError::Running);
        }
        b.test_asked = Some(now);
        b.test_step = step;
        Ok(())
    }

    pub fn op_end(&mut self, id: u8, _now: Instant) -> bool {
        self.end_lease(id)
    }

    /// STOP ALL: every lease ends. Returns the bots that had one.
    pub fn op_end_all(&mut self, _now: Instant) -> Vec<u8> {
        let ids: Vec<u8> = self.bots.iter().map(|b| b.id).collect();
        ids.into_iter().filter(|&id| self.end_lease(id)).collect()
    }
}

/// Constant-time comparison of two tokens.
fn tok_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counter_rng() -> Rng {
        let mut n = 0u32;
        Box::new(move || {
            n = n.wrapping_add(123_457);
            n
        })
    }

    fn reg(now: Instant) -> Registry {
        let mut r = Registry::new(&[(1, "Red".into()), (2, "Blue".into())], Limits::default(), counter_rng(), now);
        r.set_online(1, true);
        r.set_online(2, true);
        r
    }

    /// Asks for bot `id` and has the operator allow it: the lease's token.
    fn drive(r: &mut Registry, id: u8, current: Option<&str>, now: Instant) -> Token {
        let (tok, got, _) = r.request(id, current, now).unwrap();
        if matches!(got, Granted::Waiting(_)) {
            r.op_allow(id, now).unwrap();
        }
        tok
    }

    fn op(r: &Registry, id: u8, now: Instant) -> OpView {
        r.op_views(now).into_iter().find(|v| v.id == id).unwrap()
    }

    #[test]
    fn request_then_allow() {
        let t = Instant::now();
        let mut r = reg(t);
        let (tok, got, ended) = r.request(1, None, t).unwrap();
        assert!(ended.is_empty());
        assert_eq!(tok.len(), 64);
        let Granted::Waiting(ticket) = got else { panic!("{got:?}") };
        assert!((100..=999).contains(&ticket));
        assert_eq!(r.validate(&tok), None, "no lease while waiting");
        assert_eq!(op(&r, 1, t + Duration::from_secs(4)).request, Some(RequestView { ticket, age_s: 4 }));
        let v = r.views(Some(&tok));
        assert_eq!((v[0].ticket, v[0].free, v[0].mine), (Some(ticket), true, false));
        // Someone else sees it taken; asking again is the same request.
        assert!(!r.views(None)[0].free);
        assert_eq!(r.request(1, None, t), Err(RequestError::Waiting));
        assert_eq!(r.request(1, Some(&tok), t).unwrap().1, Granted::Waiting(ticket));

        assert_eq!(r.op_allow(1, t), Ok(Vec::new()));
        assert_eq!(r.validate(&tok), Some(1));
        assert_eq!(op(&r, 1, t).request, None);
        let v = r.views(Some(&tok));
        assert!(v[0].mine && v[0].ticket.is_none());
        assert_eq!(r.request(1, None, t), Err(RequestError::Busy));
        assert_eq!(r.request(1, Some(&tok), t).unwrap().1, Granted::Lease);
        r.check();
    }

    #[test]
    fn deny_and_expiry_tell_the_phone() {
        let t = Instant::now();
        let mut r = reg(t);
        let (a, _, _) = r.request(1, None, t).unwrap();
        assert!(r.op_deny(1, t));
        assert!(!r.op_deny(1, t), "nobody waiting now");
        assert_eq!(r.views(Some(&a))[0].answer, Some("denied"));
        assert_eq!(r.views(None)[0].answer, None, "only that phone");
        assert!(r.views(None)[0].free);
        r.expire(t + ANSWER_SHOWN);
        assert_eq!(r.views(Some(&a))[0].answer, None);

        let (b, _, _) = r.request(2, None, t).unwrap();
        r.expire(t + Duration::from_secs(59));
        assert!(op(&r, 2, t).request.is_some());
        r.expire(t + Duration::from_secs(60));
        assert!(op(&r, 2, t).request.is_none());
        assert_eq!(r.views(Some(&b))[1].answer, Some("expired"));
        assert_eq!(r.op_allow(2, t), Err(AllowError::NoRequest));
        // Asking again: a new session, with no old answer.
        let (c, _, _) = r.request(2, Some(&b), t + Duration::from_secs(61)).unwrap();
        assert_eq!(r.views(Some(&c))[1].answer, None);
    }

    #[test]
    fn open_bots_need_no_request() {
        let t = Instant::now();
        let mut r = reg(t);
        assert!(r.op_set_open(1, true));
        assert!(!r.op_set_open(9, true));
        assert!(r.views(None)[0].open);
        let (tok, got, _) = r.request(1, None, t).unwrap();
        assert_eq!(got, Granted::Lease);
        assert_eq!(r.validate(&tok), Some(1));
        assert_eq!(r.request(1, None, t), Err(RequestError::Busy));
        r.op_set_open(1, false);
        r.release(&tok, t);
        assert!(matches!(r.request(1, None, t).unwrap().1, Granted::Waiting(_)));
    }

    #[test]
    fn cancel_and_release() {
        let t = Instant::now();
        let mut r = reg(t);
        let (tok, _, _) = r.request(1, None, t).unwrap();
        assert_eq!(r.cancel(&tok), Some(1));
        assert_eq!(r.cancel(&tok), None);
        assert!(op(&r, 1, t).request.is_none());
        let tok = drive(&mut r, 1, None, t);
        assert_eq!(r.release(&tok, t), Some(1));
        assert_eq!(r.validate(&tok), None);
    }

    #[test]
    fn offline_unknown_and_testing() {
        let t = Instant::now();
        let mut r = reg(t);
        r.set_online(2, false);
        assert_eq!(r.request(2, None, t), Err(RequestError::Offline));
        assert_eq!(r.request(9, None, t), Err(RequestError::UnknownBot));
        // A request made before the bot went offline can't be allowed meanwhile.
        r.set_online(2, true);
        r.request(2, None, t).unwrap();
        r.set_online(2, false);
        assert_eq!(r.op_allow(2, t), Err(AllowError::Offline));
        assert_eq!(r.op_allow(9, t), Err(AllowError::UnknownBot));
    }

    #[test]
    fn requests_are_rate_limited() {
        let t = Instant::now();
        let limits = Limits { requests_per_min: 3, ..Limits::default() };
        let mut r = Registry::new(&[(1, "a".into())], limits, counter_rng(), t);
        r.set_online(1, true);
        for _ in 0..3 {
            let (tok, _, _) = r.request(1, None, t).unwrap();
            r.cancel(&tok);
        }
        assert_eq!(r.request(1, None, t), Err(RequestError::TooMany));
        assert!(r.request(1, None, t + Duration::from_secs(60)).is_ok());
    }

    #[test]
    fn a_forged_cookie_gets_a_fresh_token() {
        let t = Instant::now();
        let mut r = reg(t);
        let forged = "ab".repeat(32);
        let (tok, _, _) = r.request(1, Some(&forged), t).unwrap();
        assert_ne!(tok, forged);
    }

    #[test]
    fn idle_and_max_time() {
        let t = Instant::now();
        let mut r = reg(t);
        let a = drive(&mut r, 1, None, t);
        let b = drive(&mut r, 2, None, t);
        // Keep a busy; let b go idle.
        for s in (10..=590).step_by(10) {
            r.touch(&a, t + Duration::from_secs(s));
        }
        let ended = r.expire(t + Duration::from_secs(60));
        assert_eq!(ended, vec![(2, EndReason::Idle)]);
        assert_eq!(r.validate(&b), None);
        assert_eq!(r.expire(t + Duration::from_secs(600)), vec![(1, EndReason::MaxTime)]);
        assert_eq!(r.validate(&a), None);
    }

    #[test]
    fn one_bot_per_session() {
        let t = Instant::now();
        let mut r = reg(t);
        let tok = drive(&mut r, 1, None, t);
        // Asking for bot 2 keeps the session (and bot 1) while it waits.
        let (same, got, ended) = r.request(2, Some(&tok), t).unwrap();
        assert_eq!(same, tok);
        assert!(matches!(got, Granted::Waiting(_)) && ended.is_empty());
        assert_eq!(r.validate(&tok), Some(1));
        // Allowed: bot 1's lease ends.
        assert_eq!(r.op_allow(2, t), Ok(vec![(1, EndReason::Replaced)]));
        assert_eq!(r.validate(&tok), Some(2));
        r.check();
    }

    #[test]
    fn one_request_per_session() {
        let t = Instant::now();
        let mut r = reg(t);
        let (tok, _, _) = r.request(1, None, t).unwrap();
        r.request(2, Some(&tok), t).unwrap();
        assert!(op(&r, 1, t).request.is_none(), "moved to bot 2");
        assert!(op(&r, 2, t).request.is_some());
        r.check();
    }

    #[test]
    fn operator_ends_leases() {
        let t = Instant::now();
        let mut r = reg(t);
        let tok = drive(&mut r, 1, None, t);
        assert!(r.op_end(1, t));
        assert_eq!(r.validate(&tok), None);
        assert!(!r.op_end(1, t));
    }

    #[test]
    fn end_all() {
        let t = Instant::now();
        let mut r = reg(t);
        assert!(r.op_end_all(t).is_empty());
        let a = drive(&mut r, 1, None, t);
        let b = drive(&mut r, 2, None, t);
        assert_eq!(r.op_end_all(t), vec![1, 2]);
        assert_eq!((r.validate(&a), r.validate(&b)), (None, None));
        assert!(r.op_end_all(t).is_empty());
        r.check();
    }

    fn status(state: BotState) -> Status {
        Status { state, rssi: -50, cmd_age_ms: 255, faults: 0, duty: [0; 3] }
    }

    fn op_test(r: &Registry, id: u8, now: Instant) -> (bool, Option<TestView>) {
        let v = op(r, id, now);
        (v.testing, v.test)
    }

    #[test]
    fn self_test_only_on_a_free_online_bot() {
        let t = Instant::now();
        let mut r = reg(t);
        assert_eq!(r.op_self_test(9, None, t), Err(TestError::UnknownBot));
        r.set_online(2, false);
        assert_eq!(r.op_self_test(2, None, t), Err(TestError::Offline));
        r.set_online(2, true);
        let tok = drive(&mut r, 2, None, t);
        assert_eq!(r.op_self_test(2, None, t), Err(TestError::Leased));
        r.release(&tok, t);
        assert_eq!(r.op_self_test(2, None, t), Ok(()));
        assert_eq!(r.op_self_test(2, None, t), Err(TestError::Running));
    }

    #[test]
    fn nobody_drives_a_bot_under_test() {
        let t = Instant::now();
        let mut r = reg(t);
        r.op_self_test(1, None, t).unwrap();
        assert_eq!(r.request(1, None, t), Err(RequestError::Testing));
        // Still testing past the start window, while the bot says so.
        r.set_status(1, status(BotState::Testing));
        let later = t + Duration::from_secs(8);
        assert_eq!(r.request(1, None, later), Err(RequestError::Testing));
        assert_eq!(op_test(&r, 1, later), (true, None));
        // Done: the result shows, and the bot can be asked for.
        r.set_status(1, status(BotState::Idle));
        r.set_test_report(1, TestReport { run: 1, outcome: TestOutcome::Passed }, later);
        let (testing, view) = op_test(&r, 1, later + Duration::from_secs(2));
        assert!(!testing);
        assert_eq!(view.map(|v| (v.outcome, v.age_s)), Some(("passed", 2)));
        assert!(r.request(1, None, later).is_ok());
    }

    #[test]
    fn a_waiting_request_isnt_allowed_during_a_test() {
        let t = Instant::now();
        let mut r = reg(t);
        r.request(1, None, t).unwrap();
        r.op_self_test(1, None, t).unwrap();
        assert_eq!(r.op_allow(1, t), Err(AllowError::Testing));
        assert!(op(&r, 1, t).request.is_some(), "still waiting");
    }

    #[test]
    fn test_results_and_repeats() {
        let t = Instant::now();
        let mut r = reg(t);
        r.op_self_test(1, None, t).unwrap();
        let refused = TestReport { run: 4, outcome: TestOutcome::Refused { why: TestRefusal::Busy } };
        r.set_test_report(1, refused, t);
        let (testing, view) = op_test(&r, 1, t);
        assert!(!testing, "a refusal ends the wait");
        let view = view.unwrap();
        assert_eq!((view.outcome, view.why), ("refused", Some("busy")));
        // The same report again (the bot repeats it) keeps its time.
        r.set_test_report(1, refused, t + Duration::from_secs(1));
        assert_eq!(op_test(&r, 1, t + Duration::from_secs(5)).1.unwrap().age_s, 5);
        let pins = TestReport { run: 5, outcome: TestOutcome::PinFault { pins: 0x42 } };
        r.set_test_report(1, pins, t + Duration::from_secs(6));
        let v = op_test(&r, 1, t + Duration::from_secs(6)).1.unwrap();
        assert_eq!((v.outcome, v.pins), ("pin_fault", Some(0x42)));
    }

    #[test]
    fn a_lost_selftest_shows_no_answer() {
        let t = Instant::now();
        let mut r = reg(t);
        r.op_self_test(1, None, t).unwrap();
        assert_eq!(op_test(&r, 1, t + Duration::from_secs(2)), (true, None));
        let (testing, view) = op_test(&r, 1, t + TEST_START_WINDOW);
        assert!(!testing);
        assert_eq!(view.unwrap().outcome, "no_answer");
        assert!(r.request(1, None, t + TEST_START_WINDOW).is_ok());
    }

    #[test]
    fn tokens_compare_exactly() {
        assert!(tok_eq("012345", "012345"));
        assert!(!tok_eq("012345", "012346"));
        assert!(!tok_eq("012345", "01234"));
    }
}
