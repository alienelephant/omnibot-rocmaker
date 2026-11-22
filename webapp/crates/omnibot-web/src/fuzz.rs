//! The fuzz targets' logic. `fuzz/fuzz_targets/*.rs` call these with
//! libFuzzer's input, and the tests below run them as a smoke test on stable.
//! Each input is decoded into structured steps with `arbitrary`.
//!
//! - [`api`]: a sequence of requests against the users' router. The targets
//!   come from the route tables ([`USER_API`], [`ASSETS`], [`NO_CONTENT`]), and
//!   typed bodies from each route's serde type ([`app::JsonBody`]), so a route
//!   or field added there is fuzzed with no change here. The rules every
//!   response is held to are in [`check_response`].
//! - [`ws`]: the drive page's WebSocket messages.

use crate::app::{self, user_router, ws_input, App, WsIn, ASSETS, NO_CONTENT, USER_API};
use crate::registry::{Limits, Registry, Rng};
use arbitrary::{Arbitrary, Unstructured};
use axum::body::Body;
use axum::http::{header, HeaderValue, Method, Request, StatusCode};
use axum::Router;
use omnibot_proto::bot::AXIS_MAX;
use omnibot_proto::ipc::{CmdMsg, WebMsg};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc;
use tower::ServiceExt;

const HOST: &str = "10.42.2.1";
const MAX_STEPS: usize = 32;

/// One step of a scenario.
#[derive(Arbitrary, Debug)]
pub enum Step {
    Request(Req),
    /// omnibot-cmd's news: a bot comes online or goes offline.
    Online { bot: u8, online: bool },
    /// The link to omnibot-cmd drops: every bot goes offline.
    CmdLost,
    /// The operator answers a request, or opens or closes a bot.
    Operator { bot: u8, act: OpAct },
}

#[derive(Arbitrary, Debug)]
pub enum OpAct {
    Allow,
    Deny,
    Open(bool),
    End,
}

#[derive(Arbitrary, Debug)]
pub struct Req {
    pub target: Target,
    pub method: Verb,
    pub host: Host,
    pub origin: Origin,
    pub cookie: Cookie,
    /// Content-Type: application/json.
    pub json: bool,
    pub body: BodyPick,
}

#[derive(Arbitrary, Debug)]
pub enum Target {
    /// An entry of USER_API (index modulo its length).
    Api(u8),
    /// A fixed response: ASSETS, then NO_CONTENT.
    Asset(u8),
    /// Any URI at all.
    Uri(String),
}

#[derive(Arbitrary, Debug)]
pub enum Verb {
    /// The route's own method.
    Route,
    Get,
    Head,
    Post,
    Put,
    Delete,
    Other(String),
}

#[derive(Arbitrary, Debug)]
pub enum Host {
    Ours,
    Absent,
    Other(String),
}

#[derive(Arbitrary, Debug)]
pub enum Origin {
    /// http:// and the Host sent.
    Same,
    Absent,
    Other(String),
}

#[derive(Arbitrary, Debug)]
pub enum Cookie {
    Absent,
    /// A session token the server issued earlier in this scenario.
    Issued(u8),
    /// A well-formed token nobody was issued.
    Forged([u8; 32]),
    Raw(String),
}

#[derive(Arbitrary, Debug)]
pub enum BodyPick {
    /// An arbitrary value of the route's body type, from these bytes.
    Typed(Vec<u8>),
    /// A request for a real bot (1 + n % 4; bot 4 doesn't exist), optionally
    /// with a field the type doesn't have.
    RealBot { bot: u8, extra_field: Option<String> },
    Raw(Vec<u8>),
    Empty,
}

thread_local! {
    static RT: tokio::runtime::Runtime =
        tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a tokio runtime");
}

/// Fuzz target: a scenario of requests and omnibot-cmd events.
pub fn api(data: &[u8]) {
    let Ok(steps) = Vec::<Step>::arbitrary_take_rest(Unstructured::new(data)) else { return };
    RT.with(|rt| rt.block_on(run(steps)));
}

/// Fuzz target: one WebSocket message from the drive page.
pub fn ws(data: &[u8]) {
    match ws_input(data) {
        Some(WsIn::Drive(d)) => {
            assert_eq!(data.len(), 3, "a DRIVE is 3 bytes");
            for v in [d.vx(), d.vy(), d.w()] {
                assert!((-AXIS_MAX..=AXIS_MAX).contains(&v), "axis {v} out of range");
            }
            assert_eq!([d.vx() as u8, d.vy() as u8, d.w() as u8], data, "a DRIVE passes through unchanged");
        }
        Some(WsIn::Stop) => assert_eq!(data, [0x01], "STOP is the single byte 0x01"),
        None => {
            if let [vx, vy, w] = *data {
                let ok = |v: u8| (-AXIS_MAX..=AXIS_MAX).contains(&(v as i8));
                assert!(!(ok(vx) && ok(vy) && ok(w)), "an in-range DRIVE was refused");
            }
        }
    }
}

/// A fixed generator, so a crash replays exactly.
fn xorshift(mut s: u32) -> Rng {
    Box::new(move || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        s
    })
}

/// Plays a scenario; returns each request's status (for the tests).
pub async fn run(steps: Vec<Step>) -> Vec<u16> {
    let bots = [(1, "Red".to_owned()), (2, "Blue".to_owned()), (3, "Green".to_owned())];
    let (tx, mut cmd_rx) = mpsc::channel(1024);
    let app = App::new(Registry::new(&bots, Limits::default(), xorshift(0x9E37_79B9), Instant::now()), tx, String::new());
    app.from_cmd(CmdMsg::Online { bot: 1 });
    app.from_cmd(CmdMsg::Online { bot: 3 });
    let router = user_router(app.clone());
    let mut issued = Vec::new();
    let mut statuses = Vec::new();

    for step in steps.into_iter().take(MAX_STEPS) {
        match step {
            Step::Online { bot, online } => app.from_cmd(if online { CmdMsg::Online { bot } } else { CmdMsg::Offline { bot } }),
            Step::CmdLost => app.cmd_lost(),
            Step::Operator { bot, act } => {
                let mut reg = app.reg.lock().unwrap();
                let now = Instant::now();
                match act {
                    OpAct::Allow => {
                        let _ = reg.op_allow(bot, now);
                    }
                    OpAct::Deny => {
                        reg.op_deny(bot, now);
                    }
                    OpAct::Open(open) => {
                        reg.op_set_open(bot, open);
                    }
                    OpAct::End => {
                        reg.op_end(bot, now);
                    }
                }
            }
            Step::Request(r) => statuses.extend(request(&app, &router, r, &mut issued).await),
        }
        app.reg.lock().unwrap().check();
        while let Ok(m) = cmd_rx.try_recv() {
            // Only the drive page's WebSocket may move a bot.
            assert!(!matches!(m, WebMsg::Drive { .. }), "an HTTP request sent {m:?}");
        }
    }
    statuses
}

/// What was asked for, for judging the answer.
enum Kind {
    Api(&'static app::ApiRoute),
    Asset(&'static str),
    NoContent,
    Uri,
}

fn header(b: axum::http::request::Builder, name: header::HeaderName, value: &str) -> axum::http::request::Builder {
    match HeaderValue::from_str(value) {
        Ok(v) => b.header(name, v),
        Err(_) => b,
    }
}

async fn request(app: &Arc<App>, router: &Router, r: Req, issued: &mut Vec<String>) -> Option<u16> {
    let (uri, own_method, kind) = match r.target {
        Target::Api(i) => {
            let a = &USER_API[i as usize % USER_API.len()];
            (a.path.to_owned(), a.method.clone(), Kind::Api(a))
        }
        Target::Asset(i) => match i as usize % (ASSETS.len() + NO_CONTENT.len()) {
            n if n < ASSETS.len() => (ASSETS[n].0.to_owned(), Method::GET, Kind::Asset(ASSETS[n].1)),
            n => (NO_CONTENT[n - ASSETS.len()].to_owned(), Method::GET, Kind::NoContent),
        },
        Target::Uri(u) => (u, Method::GET, Kind::Uri),
    };
    let method = match r.method {
        Verb::Route => own_method.clone(),
        Verb::Get => Method::GET,
        Verb::Head => Method::HEAD,
        Verb::Post => Method::POST,
        Verb::Put => Method::PUT,
        Verb::Delete => Method::DELETE,
        Verb::Other(m) => match Method::from_bytes(m.as_bytes()) {
            Ok(m) => m,
            Err(_) => return None,
        },
    };

    let mut b = Request::builder().method(method.clone()).uri(&uri);
    let host = match &r.host {
        Host::Ours => Some(HOST.to_owned()),
        Host::Absent => None,
        Host::Other(h) => HeaderValue::from_str(h).is_ok().then(|| h.clone()),
    };
    if let Some(h) = &host {
        b = header(b, header::HOST, h);
    }
    let origin = match &r.origin {
        Origin::Same => Some(format!("http://{}", host.as_deref().unwrap_or(HOST))),
        Origin::Absent => None,
        Origin::Other(o) => HeaderValue::from_str(o).is_ok().then(|| o.clone()),
    };
    if let Some(o) = &origin {
        b = header(b, header::ORIGIN, o);
    }
    // Certainly cross-origin: no Origin, or one that isn't http://<the Host sent>.
    let cross_origin = host.is_none() || origin.as_deref() != host.as_deref().map(|h| format!("http://{h}")).as_deref();
    match &r.cookie {
        Cookie::Absent => {}
        Cookie::Issued(i) if !issued.is_empty() => b = header(b, header::COOKIE, &format!("omni_session={}", issued[*i as usize % issued.len()])),
        Cookie::Issued(_) => {}
        Cookie::Forged(t) => b = header(b, header::COOKIE, &format!("omni_session={}", t.iter().map(|x| format!("{x:02x}")).collect::<String>())),
        Cookie::Raw(c) => b = header(b, header::COOKIE, c),
    }
    if r.json {
        b = b.header(header::CONTENT_TYPE, "application/json");
    }
    let body = match r.body {
        BodyPick::Typed(bytes) => match &kind {
            Kind::Api(a) => match a.body {
                Some(t) => match (t.sample)(&mut Unstructured::new(&bytes)) {
                    Ok(v) => v,
                    Err(_) => return None,
                },
                None => bytes,
            },
            _ => bytes,
        },
        BodyPick::RealBot { bot, extra_field } => {
            let bot = 1 + bot % 4;
            let mut v = serde_json::json!({ "bot": bot });
            if let Some(f) = extra_field {
                v[f] = serde_json::Value::Bool(true);
            }
            serde_json::to_vec(&v).expect("json")
        }
        BodyPick::Raw(bytes) => bytes,
        BodyPick::Empty => Vec::new(),
    };
    let Ok(req) = b.body(Body::from(body)) else { return None }; // not a valid URI
    let path = req.uri().path().to_owned();

    let res = router.clone().oneshot(req).await.expect("the router is infallible");
    let status = res.status().as_u16();
    if let Some(token) = check_response(res, &method, &own_method, &kind, &path, cross_origin).await {
        assert!(app.reg.lock().unwrap().holds(&token), "an issued token holds no lease or request");
        issued.push(token);
    }
    Some(status)
}

/// The rules every response is held to. Returns a session token it set.
async fn check_response(res: axum::response::Response, method: &Method, own_method: &Method, kind: &Kind, path: &str, cross_origin: bool) -> Option<String> {
    let status = res.status();
    let h = res.headers().clone();
    let what = format!("{method} {path} -> {status}");

    // 1. Every response carries the security headers.
    let csp = h.get(header::CONTENT_SECURITY_POLICY).and_then(|v| v.to_str().ok()).unwrap_or_else(|| panic!("{what}: no CSP"));
    assert!(csp.contains("default-src 'none'") && csp.contains("script-src 'self'") && csp.contains("frame-ancestors 'none'"), "{what}: CSP {csp}");
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        assert_eq!(h.get(&name).and_then(|v| v.to_str().ok()), Some(value), "{what}: {name}");
    }

    // 2. Cookies are HttpOnly and SameSite=Strict; a session is set only by a
    //    successful same-origin request.
    let mut token = None;
    for c in h.get_all(header::SET_COOKIE) {
        let c = c.to_str().expect("an ASCII cookie");
        assert!(c.contains("HttpOnly") && c.contains("SameSite=Strict"), "{what}: cookie {c}");
        let value = c.split(';').next().and_then(|kv| kv.strip_prefix("omni_session=")).unwrap_or_else(|| panic!("{what}: cookie {c}"));
        if !value.is_empty() {
            assert!(status == StatusCode::OK && path == "/api/request" && !cross_origin, "{what}: set a session");
            token = Some(value.to_owned());
        }
    }

    // 3. The status is one the route documents.
    let own = method == own_method || (*own_method == Method::GET && *method == Method::HEAD);
    match kind {
        Kind::Api(a) if own => assert!(a.statuses.contains(&status.as_u16()), "{what}: not in {:?}", a.statuses),
        Kind::Asset(ct) if own => {
            assert_eq!(status, StatusCode::OK, "{what}");
            assert_eq!(h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()), Some(*ct), "{what}: content type");
        }
        Kind::NoContent if own => assert_eq!(status, StatusCode::NO_CONTENT, "{what}"),
        Kind::Api(_) | Kind::Asset(_) | Kind::NoContent => assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{what}"),
        Kind::Uri => {
            let known = USER_API.iter().any(|a| a.path == path) || ASSETS.iter().any(|a| a.0 == path) || NO_CONTENT.contains(&path);
            if !known {
                assert_eq!(status, StatusCode::SEE_OTHER, "{what}: unknown paths go to /");
            }
        }
    }

    // 4. A cross-origin POST changes nothing.
    if *method == Method::POST && cross_origin {
        assert_ne!(status, StatusCode::OK, "{what}: cross-origin POST succeeded");
    }

    // 5. The API's successes are JSON.
    if matches!(kind, Kind::Api(_)) && own && status == StatusCode::OK && *method != Method::HEAD {
        assert!(h.get(header::CONTENT_TYPE).is_some_and(|v| v.as_bytes().starts_with(b"application/json")), "{what}: not JSON");
        let body = axum::body::to_bytes(res.into_body(), 1 << 20).await.expect("a body");
        serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_else(|e| panic!("{what}: bad JSON: {e}"));
    }
    token
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(seed: &mut u64, n: usize) -> Vec<u8> {
        (0..n)
            .map(|_| {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 7;
                *seed ^= *seed << 17;
                *seed as u8
            })
            .collect()
    }

    /// A smoke run of the api target on stable; `cargo +nightly fuzz run api`
    /// explores far more.
    #[test]
    fn api_random_inputs() {
        let mut seed = 0x0123_4567_89AB_CDEF;
        for i in 0..3000 {
            let n = (i * 7) % 700;
            api(&bytes(&mut seed, n));
        }
    }

    fn req(target: Target, body: BodyPick, cookie: Cookie) -> Step {
        Step::Request(Req { target, method: Verb::Route, host: Host::Ours, origin: Origin::Same, cookie, json: true, body })
    }

    /// The harness reaches the deep states: a real request, the operator
    /// allowing it, a release, and a forged cookie that gets nothing.
    #[test]
    fn api_reaches_request_and_release() {
        let at = |path: &str| USER_API.iter().position(|a| a.path == path).unwrap() as u8;
        let claim = Target::Api(at("/api/request"));
        let release = Target::Api(USER_API.iter().position(|a| a.path == "/api/release").unwrap() as u8);
        let bots = Target::Api(USER_API.iter().position(|a| a.path == "/api/bots").unwrap() as u8);
        let statuses = RT.with(|rt| {
            rt.block_on(run(vec![
                req(claim, BodyPick::RealBot { bot: 0, extra_field: None }, Cookie::Absent),
                Step::Operator { bot: 1, act: OpAct::Allow },
                req(bots, BodyPick::Empty, Cookie::Issued(0)),
                req(release, BodyPick::Empty, Cookie::Issued(0)),
                req(Target::Api(at("/api/request")), BodyPick::RealBot { bot: 2, extra_field: Some("admin".into()) }, Cookie::Forged([7; 32])),
                req(Target::Uri("/../../etc/passwd".into()), BodyPick::Empty, Cookie::Absent),
            ]))
        });
        // asked, listed, released, refused (unknown field), sent home
        assert_eq!(statuses, [200, 200, 200, 422, 303]);
    }

    #[test]
    fn ws_every_short_message() {
        ws(&[]);
        for a in 0..=255u8 {
            ws(&[a]);
            for b in 0..=255u8 {
                ws(&[a, b]);
                for c in 0..=255u8 {
                    ws(&[a, b, c]);
                }
            }
        }
        ws(&[0, 0, 0, 0]);
    }
}
