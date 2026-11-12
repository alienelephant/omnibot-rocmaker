//! Who may drive what (docs/ARCHITECTURE.md sections 3.3 and 3.6): each bot's
//! one-time code, its lease, and the brute-force limits. Pure and clock-free:
//! the caller passes `now`, so every rule is unit-tested.
//!
//! - A code is 6 digits from the OS random generator. It's replaced when used,
//!   when the lease it opened ends, and after `code_ttl` unused.
//! - A lease ties one session token to one bot. It ends after `idle` with no
//!   input, after `max_drive` (0 = no limit), on release, or by the operator.
//! - 5 wrong codes for a bot within a minute lock that bot's code entry for a
//!   minute; 30 wrong codes in all lock every bot's.

use omnibot_proto::bot::Status;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Limits {
    pub idle: Duration,
    pub max_drive: Duration,
    pub code_ttl: Duration,
    pub fail_window: Duration,
    pub fails_per_bot: usize,
    pub fails_global: usize,
    pub lockout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            idle: Duration::from_secs(60),
            max_drive: Duration::from_secs(600),
            code_ttl: Duration::from_secs(600),
            fail_window: Duration::from_secs(60),
            fails_per_bot: 5,
            fails_global: 30,
            lockout: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimError {
    UnknownBot,
    Offline,
    Busy,
    Locked,
    WrongCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Released,
    Idle,
    MaxTime,
    Operator,
    Replaced, // the same session claimed another bot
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

struct Bot {
    id: u8,
    name: String,
    online: bool,
    status: Option<Status>,
    code: String,
    code_at: Instant,
    lease: Option<Lease>,
    fails: VecDeque<Instant>,
    locked_until: Option<Instant>,
}

/// What a visitor sees of a bot.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BotView {
    pub id: u8,
    pub name: String,
    pub online: bool,
    pub free: bool,
    pub mine: bool,
}

/// What the operator sees.
#[derive(Debug, Clone, serde::Serialize)]
pub struct OpView {
    pub id: u8,
    pub name: String,
    pub online: bool,
    pub state: Option<String>,
    pub rssi: Option<i8>,
    pub code: String,
    pub code_expires_s: u64,
    pub leased: bool,
    pub lease_idle_s: Option<u64>,
    pub lease_left_s: Option<u64>,
    pub locked_s: u64,
}

/// The leases are the only record of sessions: a token is valid while a bot's
/// lease holds it (at most 16 bots, so a scan is cheap, and it's constant-time).
pub struct Registry {
    bots: Vec<Bot>,
    global_fails: VecDeque<Instant>,
    global_locked_until: Option<Instant>,
    limits: Limits,
    rng: Rng,
}

fn secs(d: Duration) -> u64 {
    d.as_secs()
}

impl Registry {
    pub fn new(bots: &[(u8, String)], limits: Limits, mut rng: Rng, now: Instant) -> Self {
        let bots = bots
            .iter()
            .map(|(id, name)| Bot {
                id: *id,
                name: name.clone(),
                online: false,
                status: None,
                code: new_code(&mut rng),
                code_at: now,
                lease: None,
                fails: VecDeque::new(),
                locked_until: None,
            })
            .collect();
        Registry { bots, global_fails: VecDeque::new(), global_locked_until: None, limits, rng }
    }

    fn bot(&self, id: u8) -> Option<&Bot> {
        self.bots.iter().find(|b| b.id == id)
    }
    fn bot_mut(&mut self, id: u8) -> Option<&mut Bot> {
        self.bots.iter_mut().find(|b| b.id == id)
    }

    fn token(&mut self) -> Token {
        (0..8).map(|_| format!("{:08x}", (self.rng)())).collect()
    }

    fn rotate_code(&mut self, id: u8, now: Instant) {
        let code = new_code(&mut self.rng);
        if let Some(b) = self.bot_mut(id) {
            b.code = code;
            b.code_at = now;
        }
    }

    /// Ends a bot's lease (and so its session), replacing the code.
    fn end_lease(&mut self, id: u8, now: Instant) -> bool {
        let Some(b) = self.bot_mut(id) else { return false };
        if b.lease.take().is_none() {
            return false;
        }
        self.rotate_code(id, now);
        true
    }

    /// Trying `code` for bot `id`. `current` is the visitor's existing token,
    /// if any: its lease on another bot ends (one bot per session). Returns the
    /// token for the new lease, and any lease that ended.
    pub fn claim(&mut self, id: u8, code: &str, current: Option<&str>, now: Instant) -> Result<(Token, Vec<(u8, EndReason)>), ClaimError> {
        let window = self.limits.fail_window;
        self.global_fails.retain(|t| now.saturating_duration_since(*t) < window);
        if self.global_locked_until.is_some_and(|t| now < t) {
            return Err(ClaimError::Locked);
        }
        let b = self.bots.iter_mut().find(|b| b.id == id).ok_or(ClaimError::UnknownBot)?;
        b.fails.retain(|t| now.saturating_duration_since(*t) < window);
        if b.locked_until.is_some_and(|t| now < t) {
            return Err(ClaimError::Locked);
        }
        if let (Some(l), Some(cur)) = (&b.lease, current) {
            if l.token == cur {
                return Ok((l.token.clone(), Vec::new())); // already yours
            }
        }
        if b.lease.is_some() {
            return Err(ClaimError::Busy);
        }
        if !b.online {
            return Err(ClaimError::Offline);
        }
        if !code_eq(&b.code, code) {
            b.fails.push_back(now);
            if b.fails.len() >= self.limits.fails_per_bot {
                b.locked_until = Some(now + self.limits.lockout);
                b.fails.clear();
                log::warn!("bot {id}: too many wrong codes: locked for {:?}", self.limits.lockout);
            }
            self.global_fails.push_back(now);
            if self.global_fails.len() >= self.limits.fails_global {
                self.global_locked_until = Some(now + self.limits.lockout);
                self.global_fails.clear();
                log::warn!("too many wrong codes overall: all code entry locked for {:?}", self.limits.lockout);
            }
            return Err(ClaimError::WrongCode);
        }

        let mut ended = Vec::new();
        if let Some(other) = current.and_then(|c| self.validate(c)) {
            if self.end_lease(other, now) {
                ended.push((other, EndReason::Replaced));
            }
        }
        let token = self.token();
        let b = self.bot_mut(id).expect("found above");
        b.lease = Some(Lease { token: token.clone(), started: now, last_input: now });
        b.fails.clear();
        self.rotate_code(id, now); // used: the next one is for whoever comes next
        Ok((token, ended))
    }

    /// The bot this token holds a lease on.
    pub fn validate(&self, token: &str) -> Option<u8> {
        self.bots.iter().find(|b| b.lease.as_ref().is_some_and(|l| code_eq(&l.token, token))).map(|b| b.id)
    }

    /// The rules every state must keep (checked by the fuzzer and the tests).
    #[cfg(any(test, feature = "fuzz"))]
    pub fn check(&self) {
        let mut tokens: Vec<&str> = self.bots.iter().filter_map(|b| b.lease.as_ref()).map(|l| l.token.as_str()).collect();
        let leases = tokens.len();
        tokens.sort_unstable();
        tokens.dedup();
        assert_eq!(tokens.len(), leases, "one token holds two leases");
        for b in &self.bots {
            assert!(b.code.len() == 6 && b.code.bytes().all(|c| c.is_ascii_digit()), "bot {}: code {:?}", b.id, b.code);
            if let Some(l) = &b.lease {
                assert!(l.token.len() == 64 && l.token.bytes().all(|c| c.is_ascii_hexdigit()), "bot {}: token", b.id);
                assert_eq!(self.validate(&l.token), Some(b.id));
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

    pub fn release(&mut self, token: &str, now: Instant) -> Option<u8> {
        let id = self.validate(token)?;
        self.end_lease(id, now).then_some(id)
    }

    /// Ends idle and over-time leases and replaces stale codes. Call every second.
    pub fn expire(&mut self, now: Instant) -> Vec<(u8, EndReason)> {
        let mut ended = Vec::new();
        let (idle, max, ttl) = (self.limits.idle, self.limits.max_drive, self.limits.code_ttl);
        let ids: Vec<u8> = self.bots.iter().map(|b| b.id).collect();
        for id in ids {
            let b = self.bot(id).expect("listed");
            let reason = b.lease.as_ref().and_then(|l| {
                if now.saturating_duration_since(l.last_input) >= idle {
                    Some(EndReason::Idle)
                } else if !max.is_zero() && now.saturating_duration_since(l.started) >= max {
                    Some(EndReason::MaxTime)
                } else {
                    None
                }
            });
            let stale = b.lease.is_none() && now.saturating_duration_since(b.code_at) >= ttl;
            if let Some(r) = reason {
                self.end_lease(id, now);
                ended.push((id, r));
            } else if stale {
                self.rotate_code(id, now);
            }
        }
        ended
    }

    pub fn set_online(&mut self, id: u8, online: bool) {
        if let Some(b) = self.bot_mut(id) {
            b.online = online;
            if !online {
                b.status = None;
            }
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
        }
    }

    pub fn online(&self, id: u8) -> bool {
        self.bot(id).is_some_and(|b| b.online)
    }

    pub fn status(&self, id: u8) -> Option<Status> {
        self.bot(id).and_then(|b| b.status)
    }

    pub fn views(&self, token: Option<&str>) -> Vec<BotView> {
        self.bots
            .iter()
            .map(|b| BotView {
                id: b.id,
                name: b.name.clone(),
                online: b.online,
                free: b.lease.is_none(),
                mine: b.lease.as_ref().is_some_and(|l| Some(l.token.as_str()) == token),
            })
            .collect()
    }

    // ------------------------------------------------------------ operator

    pub fn op_views(&self, now: Instant) -> Vec<OpView> {
        let l = &self.limits;
        let global_locked = self.global_locked_until.map_or(0, |t| secs(t.saturating_duration_since(now)));
        self.bots
            .iter()
            .map(|b| OpView {
                id: b.id,
                name: b.name.clone(),
                online: b.online,
                state: b.status.map(|s| format!("{:?}", s.state)),
                rssi: b.status.map(|s| s.rssi),
                code: b.code.clone(),
                code_expires_s: if b.lease.is_some() { 0 } else { secs(l.code_ttl.saturating_sub(now.saturating_duration_since(b.code_at))) },
                leased: b.lease.is_some(),
                lease_idle_s: b.lease.as_ref().map(|x| secs(now.saturating_duration_since(x.last_input))),
                lease_left_s: b.lease.as_ref().filter(|_| !l.max_drive.is_zero()).map(|x| secs(l.max_drive.saturating_sub(now.saturating_duration_since(x.started)))),
                locked_s: global_locked.max(b.locked_until.map_or(0, |t| secs(t.saturating_duration_since(now)))),
            })
            .collect()
    }

    pub fn op_end(&mut self, id: u8, now: Instant) -> bool {
        self.end_lease(id, now)
    }

    /// STOP ALL: every lease ends. Returns the bots that had one.
    pub fn op_end_all(&mut self, now: Instant) -> Vec<u8> {
        let ids: Vec<u8> = self.bots.iter().map(|b| b.id).collect();
        ids.into_iter().filter(|&id| self.end_lease(id, now)).collect()
    }

    pub fn op_regenerate(&mut self, id: u8, now: Instant) -> bool {
        if self.bot(id).is_none() {
            return false;
        }
        self.rotate_code(id, now);
        true
    }

    pub fn op_unlock(&mut self, id: u8) {
        if let Some(b) = self.bot_mut(id) {
            b.locked_until = None;
            b.fails.clear();
        }
    }
}

/// 6 digits, uniform (rejection sampling avoids modulo bias).
fn new_code(rng: &mut Rng) -> String {
    loop {
        let v = rng();
        if v < u32::MAX - (u32::MAX % 1_000_000) {
            return format!("{:06}", v % 1_000_000);
        }
    }
}

/// Constant-time comparison of two short strings.
fn code_eq(a: &str, b: &str) -> bool {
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

    fn code(r: &Registry, id: u8) -> String {
        r.op_views(Instant::now()).into_iter().find(|v| v.id == id).unwrap().code
    }

    #[test]
    fn claim_and_drive() {
        let t = Instant::now();
        let mut r = reg(t);
        let c = code(&r, 1);
        assert_eq!(c.len(), 6);
        let (tok, ended) = r.claim(1, &c, None, t).unwrap();
        assert!(ended.is_empty());
        assert_eq!(tok.len(), 64);
        assert_eq!(r.validate(&tok), Some(1));
        assert_ne!(code(&r, 1), c, "a used code is replaced");
        // The code can't be used twice, and the bot is busy anyway.
        assert_eq!(r.claim(1, &c, None, t), Err(ClaimError::Busy));
        // Claiming again with the same token is a no-op.
        assert_eq!(r.claim(1, "000000", Some(&tok), t).unwrap().0, tok);
        let v = r.views(Some(&tok));
        assert!(v[0].mine && !v[0].free);
        assert!(v[1].free && !v[1].mine);
    }

    #[test]
    fn wrong_codes_lock_a_bot() {
        let t = Instant::now();
        let mut r = reg(t);
        let good = code(&r, 1);
        let bad = if good == "000000" { "000001" } else { "000000" };
        for _ in 0..4 {
            assert_eq!(r.claim(1, bad, None, t), Err(ClaimError::WrongCode));
        }
        assert_eq!(r.claim(1, bad, None, t), Err(ClaimError::WrongCode)); // the 5th locks it
        assert_eq!(r.claim(1, &good, None, t), Err(ClaimError::Locked));
        assert!(r.claim(2, &code(&r, 2), None, t).is_ok(), "other bots unaffected");
        let later = t + Duration::from_secs(61);
        assert!(r.claim(1, &good, None, later).is_ok());
    }

    #[test]
    fn failures_age_out() {
        let t = Instant::now();
        let mut r = reg(t);
        for i in 0..20u64 {
            let _ = r.claim(1, "x", None, t + Duration::from_secs(i * 20)); // one every 20 s: never 5 in a minute
        }
        let now = t + Duration::from_secs(400);
        assert!(r.claim(1, &code(&r, 1), None, now).is_ok());
    }

    #[test]
    fn global_lockout() {
        let t = Instant::now();
        let limits = Limits { fails_per_bot: 100, fails_global: 3, ..Limits::default() };
        let mut r = Registry::new(&[(1, "a".into()), (2, "b".into())], limits, counter_rng(), t);
        r.set_online(1, true);
        r.set_online(2, true);
        for _ in 0..3 {
            let _ = r.claim(1, "x", None, t);
        }
        assert_eq!(r.claim(2, &code(&r, 2), None, t), Err(ClaimError::Locked));
    }

    #[test]
    fn offline_and_unknown() {
        let t = Instant::now();
        let mut r = reg(t);
        r.set_online(2, false);
        assert_eq!(r.claim(2, &code(&r, 2), None, t), Err(ClaimError::Offline));
        assert_eq!(r.claim(9, "123456", None, t), Err(ClaimError::UnknownBot));
    }

    #[test]
    fn idle_and_max_time() {
        let t = Instant::now();
        let mut r = reg(t);
        let (a, _) = r.claim(1, &code(&r, 1), None, t).unwrap();
        let (b, _) = r.claim(2, &code(&r, 2), None, t).unwrap();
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
    fn stale_codes_rotate() {
        let t = Instant::now();
        let mut r = reg(t);
        let c = code(&r, 1);
        r.expire(t + Duration::from_secs(599));
        assert_eq!(code(&r, 1), c);
        r.expire(t + Duration::from_secs(600));
        assert_ne!(code(&r, 1), c);
    }

    #[test]
    fn one_bot_per_session() {
        let t = Instant::now();
        let mut r = reg(t);
        let (tok, _) = r.claim(1, &code(&r, 1), None, t).unwrap();
        let (tok2, ended) = r.claim(2, &code(&r, 2), Some(&tok), t).unwrap();
        assert_eq!(ended, vec![(1, EndReason::Replaced)]);
        assert_eq!(r.validate(&tok), None);
        assert_eq!(r.validate(&tok2), Some(2));
    }

    #[test]
    fn release_and_operator() {
        let t = Instant::now();
        let mut r = reg(t);
        let (tok, _) = r.claim(1, &code(&r, 1), None, t).unwrap();
        assert_eq!(r.release(&tok, t), Some(1));
        assert_eq!(r.validate(&tok), None);
        let (tok, _) = r.claim(1, &code(&r, 1), None, t).unwrap();
        let before = code(&r, 1);
        assert!(r.op_end(1, t));
        assert_eq!(r.validate(&tok), None);
        assert_ne!(code(&r, 1), before);
        let c = code(&r, 2);
        assert!(r.op_regenerate(2, t));
        assert_ne!(code(&r, 2), c);
    }

    #[test]
    fn end_all() {
        let t = Instant::now();
        let mut r = reg(t);
        assert!(r.op_end_all(t).is_empty());
        let (a, _) = r.claim(1, &code(&r, 1), None, t).unwrap();
        let (b, _) = r.claim(2, &code(&r, 2), None, t).unwrap();
        assert_eq!(r.op_end_all(t), vec![1, 2]);
        assert_eq!((r.validate(&a), r.validate(&b)), (None, None));
        assert!(r.op_end_all(t).is_empty());
        r.check();
    }

    #[test]
    fn codes_are_six_digits_and_compare_exactly() {
        let mut rng = os_rng();
        for _ in 0..1000 {
            let c = new_code(&mut rng);
            assert_eq!(c.len(), 6);
            assert!(c.bytes().all(|b| b.is_ascii_digit()));
        }
        assert!(code_eq("012345", "012345"));
        assert!(!code_eq("012345", "012346"));
        assert!(!code_eq("012345", "01234"));
    }
}
