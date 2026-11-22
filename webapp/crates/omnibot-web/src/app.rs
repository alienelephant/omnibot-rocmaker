//! The two HTTP faces of omnibot-web (docs/ARCHITECTURE.md section 3):
//!
//! - the phones' app on the users' network: the bot list, asking for a bot, the
//!   drive page and its WebSocket, and the OS connectivity checks;
//! - the operator page, on its own listener (localhost, over SSH), behind a
//!   password.
//!
//! Plain HTTP (no internet means no certificate, section 3.1): the session
//! cookie is HttpOnly and SameSite=Strict, every state-changing request and
//! the WebSocket must come from our own origin, and the CSP allows only our
//! own scripts.

use crate::registry::{os_rng, AllowError, EndReason, Granted, Registry, RequestError, TestError};
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post, MethodRouter};
use axum::{Json, Router};
use base64::Engine;
use omnibot_proto::bot::Drive;
use omnibot_proto::ipc::{CmdMsg, WebMsg};
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};

const COOKIE: &str = "omni_session";
/// Browser -> server: 3-byte DRIVE (vx vy w), or this 1-byte STOP.
const WS_STOP: u8 = 0x01;
/// Server -> browser, besides CmdMsg's Status/Online/Offline: the lease ended (reason).
const WS_LEASE_ENDED: u8 = 0x90;
/// Server -> browser on connect: you drive this bot.
const WS_HELLO: u8 = 0x91;
/// DRIVEs faster than this from one page are dropped (it sends ~30 Hz).
const WS_MIN_INTERVAL: Duration = Duration::from_millis(18);

static INDEX_HTML: &str = include_str!("../static/index.html");
static DRIVE_HTML: &str = include_str!("../static/drive.html");
static OPERATOR_HTML: &str = include_str!("../static/operator.html");
static APP_JS: &str = include_str!("../static/app.js");
static DRIVE_JS: &str = include_str!("../static/drive.js");
static OPERATOR_JS: &str = include_str!("../static/operator.js");
static STYLE_CSS: &str = include_str!("../static/style.css");

pub struct App {
    pub reg: Mutex<Registry>,
    cmd: mpsc::Sender<WebMsg>,
    pub events: broadcast::Sender<(u8, CmdMsg)>,
    op_hash: String,
    op_verified: Mutex<Option<String>>, // the last Authorization header that verified
}

impl App {
    pub fn new(reg: Registry, cmd: mpsc::Sender<WebMsg>, op_hash: String) -> Arc<App> {
        let (events, _) = broadcast::channel(256);
        Arc::new(App { reg: Mutex::new(reg), cmd, events, op_hash, op_verified: Mutex::new(None) })
    }

    fn reg(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.reg.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// To omnibot-cmd. Dropped if the link is backed up or down.
    pub fn send(&self, m: WebMsg) {
        if self.cmd.try_send(m).is_err() {
            log::debug!("omnibot-cmd link busy or down: dropped {m:?}");
        }
    }

    /// From omnibot-cmd.
    pub fn from_cmd(&self, m: CmdMsg) {
        let bot = match m {
            CmdMsg::Status { bot, status } => {
                self.reg().set_status(bot, status);
                bot
            }
            CmdMsg::Online { bot } => {
                self.reg().set_online(bot, true);
                bot
            }
            CmdMsg::Offline { bot } => {
                self.reg().set_online(bot, false);
                bot
            }
            CmdMsg::TestReport { bot, report } => {
                // For the operator page only: the drive pages never see it.
                log::info!("bot {bot}: self-test {}: {:?}", report.run, report.outcome);
                self.reg().set_test_report(bot, report, Instant::now());
                return;
            }
        };
        let _ = self.events.send((bot, m));
    }

    pub fn cmd_lost(&self) {
        let ids: Vec<u8> = {
            let mut r = self.reg();
            r.set_all_offline();
            r.views(None).iter().map(|v| v.id).collect()
        };
        for bot in ids {
            let _ = self.events.send((bot, CmdMsg::Offline { bot }));
        }
    }

    /// Leases that ended: their bots stop. Call it with the registry still
    /// locked from ending them: a session sends DRIVE only under that lock and
    /// only with a live lease, so no DRIVE can reach omnibot-cmd after this
    /// STOP (a DRIVE cancels a STOP still being retried).
    pub fn ended(&self, ended: Vec<(u8, EndReason)>) {
        for (bot, why) in ended {
            log::info!("bot {bot}: lease ended ({why:?})");
            self.send(WebMsg::Stop { bot });
        }
    }

    /// Ends idle and over-time leases. Call every second.
    pub fn expire(&self) {
        let mut reg = self.reg();
        let ended = reg.expire(Instant::now());
        self.ended(ended);
    }

    /// The operator's STOP ALL: every session ends, then every bot stops,
    /// leased or not. The drive pages see their lease end within half a second.
    pub fn stop_all(&self) {
        let mut reg = self.reg();
        let ended = reg.op_end_all(Instant::now());
        log::warn!("operator: STOP ALL ({} session(s) ended)", ended.len());
        self.ended(ended.into_iter().map(|b| (b, EndReason::Operator)).collect());
        self.send(WebMsg::StopAll);
    }
}

// ------------------------------------------------------------------ helpers

fn cookie_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    raw.split(';').map(str::trim).find_map(|kv| kv.strip_prefix(COOKIE).and_then(|v| v.strip_prefix('=')))
        .filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned)
}

fn safe_host(headers: &HeaderMap) -> Option<String> {
    let h = headers.get(header::HOST)?.to_str().ok()?;
    (!h.is_empty() && h.len() <= 253 && h.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))).then(|| h.to_owned())
}

/// The request comes from a page we served: Origin is http://<our Host>.
fn same_origin(headers: &HeaderMap) -> bool {
    let (Some(host), Some(origin)) = (safe_host(headers), headers.get(header::ORIGIN).and_then(|o| o.to_str().ok())) else {
        return false;
    };
    origin == format!("http://{host}")
}

fn text(ct: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, ct)], body).into_response()
}

fn json_error(status: StatusCode, msg: &str) -> Response {
    (status, Json(serde_json::json!({ "error": msg }))).into_response()
}

async fn security_headers(req: Request, next: Next) -> Response {
    let host = safe_host(req.headers());
    let mut res = next.run(req).await;
    let csp = format!(
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'{}; \
         base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        host.map(|h| format!(" ws://{h}")).unwrap_or_default()
    );
    let h = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

// ----------------------------------------------------------------- user app

const HTML: &str = "text/html; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const APPLE_SUCCESS: &str = "<HTML><HEAD><TITLE>Success</TITLE></HEAD><BODY>Success</BODY></HTML>";

/// Fixed responses, `(path, content type, body)`: the pages and their files,
/// and the OS connectivity checks, answered "online" so phones keep using this
/// Wi-Fi instead of switching to mobile data (section 3.2).
pub static ASSETS: &[(&str, &str, &str)] = &[
    ("/", HTML, INDEX_HTML),
    ("/drive", HTML, DRIVE_HTML),
    ("/app.js", JS, APP_JS),
    ("/drive.js", JS, DRIVE_JS),
    ("/style.css", CSS, STYLE_CSS),
    ("/hotspot-detect.html", "text/html", APPLE_SUCCESS),
    ("/library/test/success.html", "text/html", APPLE_SUCCESS),
    ("/connecttest.txt", "text/plain", "Microsoft Connect Test"),
    ("/ncsi.txt", "text/plain", "Microsoft NCSI"),
];
/// Android's connectivity checks: 204, no body.
pub static NO_CONTENT: &[&str] = &["/generate_204", "/gen_204"];

/// A JSON body a route takes: its serde type, and in fuzz builds a generator
/// that makes arbitrary values of that type.
#[derive(Clone, Copy)]
pub struct JsonBody {
    pub type_name: &'static str,
    /// An arbitrary value of the type, serialized: the fuzzer's typed payload.
    #[cfg(any(test, feature = "fuzz"))]
    pub sample: fn(&mut arbitrary::Unstructured) -> arbitrary::Result<Vec<u8>>,
}

#[cfg(any(test, feature = "fuzz"))]
fn sample<T: for<'a> arbitrary::Arbitrary<'a> + serde::Serialize>(u: &mut arbitrary::Unstructured) -> arbitrary::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&T::arbitrary(u)?).expect("a request type serializes"))
}

macro_rules! json_body {
    ($t:ty) => {
        Some(JsonBody {
            type_name: stringify!($t),
            #[cfg(any(test, feature = "fuzz"))]
            sample: sample::<$t>,
        })
    };
}

/// One route of the users' API. The router is built from [`USER_API`], and
/// the fuzzer (`fuzz.rs`, `fuzz/`) drives every entry of it, so a new route is
/// fuzzed as soon as it's listed here.
pub struct ApiRoute {
    pub method: Method,
    pub path: &'static str,
    pub body: Option<JsonBody>,
    /// Every status the route may answer, axum's own rejections included.
    pub statuses: &'static [u16],
    handler: fn() -> MethodRouter<Arc<App>>,
}

pub static USER_API: &[ApiRoute] = &[
    ApiRoute { method: Method::GET, path: "/api/bots", body: None, statuses: &[200], handler: || get(api_bots) },
    ApiRoute {
        method: Method::POST,
        path: "/api/request",
        body: json_body!(RequestReq),
        // ours: 200 403 404 409 429 503; axum's JSON rejections: 400 413 415 422
        statuses: &[200, 400, 403, 404, 409, 413, 415, 422, 429, 503],
        handler: || post(api_request),
    },
    ApiRoute { method: Method::POST, path: "/api/cancel", body: None, statuses: &[200, 403], handler: || post(api_cancel) },
    ApiRoute { method: Method::POST, path: "/api/release", body: None, statuses: &[200, 403], handler: || post(api_release) },
    // Without a real upgrade (as in the fuzzer) axum refuses before our checks: 400, 405, 426.
    ApiRoute { method: Method::GET, path: "/ws/drive", body: None, statuses: &[400, 401, 403, 405, 426], handler: || get(ws_drive) },
];

pub fn user_router(app: Arc<App>) -> Router {
    let mut r = Router::new();
    for &(path, ct, body) in ASSETS {
        r = r.route(path, get(move || async move { text(ct, body) }));
    }
    for &path in NO_CONTENT {
        r = r.route(path, get(|| async { StatusCode::NO_CONTENT }));
    }
    for api in USER_API {
        r = r.route(api.path, (api.handler)());
    }
    r.fallback(|| async { Redirect::to("/") }).layer(middleware::from_fn(security_headers)).with_state(app)
}

async fn api_bots(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let token = cookie_token(&headers);
    Json(app.reg().views(token.as_deref())).into_response()
}

/// POST /api/request: a phone asks for a bot. An open bot is its at once;
/// otherwise it waits for the operator, and the bot list shows the answer.
#[derive(Debug, Deserialize)]
#[cfg_attr(any(test, feature = "fuzz"), derive(arbitrary::Arbitrary, serde::Serialize))]
#[serde(deny_unknown_fields)]
pub struct RequestReq {
    pub bot: u8,
}

fn session_cookie(token: &str) -> String {
    format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/")
}

async fn api_request(State(app): State<Arc<App>>, headers: HeaderMap, Json(req): Json<RequestReq>) -> Response {
    if !same_origin(&headers) {
        return json_error(StatusCode::FORBIDDEN, "bad origin");
    }
    let current = cookie_token(&headers);
    let mut reg = app.reg();
    let result = reg.request(req.bot, current.as_deref(), Instant::now());
    if let Ok((_, _, ended)) = &result {
        app.ended(ended.clone());
    }
    drop(reg);
    match result {
        Ok((token, got, _)) => {
            let body = match got {
                Granted::Lease => {
                    log::info!("bot {}: taken (open)", req.bot);
                    serde_json::json!({ "ok": true, "driving": true })
                }
                Granted::Waiting(ticket) => {
                    log::info!("bot {}: request #{ticket}", req.bot);
                    serde_json::json!({ "ok": true, "driving": false, "ticket": ticket })
                }
            };
            ([(header::SET_COOKIE, session_cookie(&token))], Json(body)).into_response()
        }
        Err(RequestError::Busy) => json_error(StatusCode::CONFLICT, "someone is driving this bot"),
        Err(RequestError::Waiting) => json_error(StatusCode::CONFLICT, "someone else is waiting for this bot"),
        Err(RequestError::Testing) => json_error(StatusCode::CONFLICT, "this bot is being tested: try again in a few seconds"),
        Err(RequestError::TooMany) => json_error(StatusCode::TOO_MANY_REQUESTS, "too many requests: wait a minute"),
        Err(RequestError::Offline) => json_error(StatusCode::SERVICE_UNAVAILABLE, "this bot is offline"),
        Err(RequestError::UnknownBot) => json_error(StatusCode::NOT_FOUND, "no such bot"),
    }
}

/// POST /api/cancel: stop waiting. A lease the session has stays.
async fn api_cancel(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if !same_origin(&headers) {
        return json_error(StatusCode::FORBIDDEN, "bad origin");
    }
    if let Some(token) = cookie_token(&headers) {
        if let Some(bot) = app.reg().cancel(&token) {
            log::info!("bot {bot}: request cancelled");
        }
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn api_release(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if !same_origin(&headers) {
        return json_error(StatusCode::FORBIDDEN, "bad origin");
    }
    if let Some(token) = cookie_token(&headers) {
        let mut reg = app.reg();
        if let Some(bot) = reg.release(&token, Instant::now()) {
            app.ended(vec![(bot, EndReason::Released)]);
        }
    }
    let clear = format!("{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
    ([(header::SET_COOKIE, clear)], Json(serde_json::json!({ "ok": true }))).into_response()
}

async fn ws_drive(State(app): State<Arc<App>>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(token) = cookie_token(&headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Some(bot) = app.reg().validate(&token) else { return StatusCode::UNAUTHORIZED.into_response() };
    ws.max_message_size(64).max_frame_size(64).on_upgrade(move |sock| drive_session(app, token, bot, sock))
}

/// A message from the drive page.
#[derive(Debug)]
pub enum WsIn {
    Drive(Drive),
    Stop,
}

/// The drive page's binary messages: a 3-byte DRIVE (vx vy w, each within
/// ±100) or a 1-byte STOP. Anything else (None) ends the session.
pub fn ws_input(data: &[u8]) -> Option<WsIn> {
    match *data {
        [vx, vy, w] => Drive::checked(vx as i8, vy as i8, w as i8).map(WsIn::Drive),
        [WS_STOP] => Some(WsIn::Stop),
        _ => None,
    }
}

enum Input {
    Ok,
    LeaseGone,
    Bad,
}

/// One message from the drive page. The lease is checked and the message
/// sent under one lock, so a lease that ends (STOP ALL, End turn, idle) is
/// never followed by a DRIVE from it.
fn on_input(app: &App, token: &str, bot: u8, data: &[u8], last_drive: &mut Option<Instant>) -> Input {
    let now = Instant::now();
    let mut reg = app.reg();
    if reg.touch(token, now) != Some(bot) {
        return Input::LeaseGone;
    }
    match ws_input(data) {
        Some(WsIn::Drive(drive)) => {
            if !last_drive.is_some_and(|t| now.duration_since(t) < WS_MIN_INTERVAL) {
                *last_drive = Some(now);
                app.send(WebMsg::Drive { bot, drive });
            }
        }
        Some(WsIn::Stop) => app.send(WebMsg::Stop { bot }),
        None => return Input::Bad,
    }
    drop(reg);
    Input::Ok
}

/// One drive page. Only the lease holder gets here, and only DRIVE and STOP
/// for its own bot leave it. Closing the page stops the bot (the lease stays
/// until it goes idle, so a reload doesn't lose the bot).
async fn drive_session(app: Arc<App>, token: String, bot: u8, mut sock: WebSocket) {
    let mut events = app.events.subscribe();
    let mut hello = vec![vec![WS_HELLO, bot]];
    {
        let r = app.reg();
        hello.push(if r.online(bot) { CmdMsg::Online { bot } } else { CmdMsg::Offline { bot } }.encode());
        if let Some(status) = r.status(bot) {
            hello.push(CmdMsg::Status { bot, status }.encode());
        }
    }
    for m in hello {
        if sock.send(Message::Binary(m.into())).await.is_err() {
            return;
        }
    }
    let mut check = tokio::time::interval(Duration::from_millis(500));
    let mut last_drive: Option<Instant> = None;
    loop {
        tokio::select! {
            m = sock.recv() => {
                let data = match m {
                    Some(Ok(Message::Binary(b))) => b,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => break, // closed, an error, or text: we only speak binary
                };
                match on_input(&app, &token, bot, &data, &mut last_drive) {
                    Input::Ok => {}
                    Input::LeaseGone => {
                        let _ = sock.send(Message::Binary(vec![WS_LEASE_ENDED, 0].into())).await;
                        break;
                    }
                    Input::Bad => break,
                }
            }
            e = events.recv() => match e {
                Ok((b, msg)) if b == bot => {
                    if sock.send(Message::Binary(msg.encode().into())).await.is_err() {
                        break;
                    }
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = check.tick() => {
                if app.reg().validate(&token) != Some(bot) {
                    let _ = sock.send(Message::Binary(vec![WS_LEASE_ENDED, 0].into())).await;
                    break;
                }
            }
        }
    }
    app.send(WebMsg::Stop { bot });
    let _ = sock.send(Message::Close(None)).await;
}

// ------------------------------------------------------------------ operator

pub fn operator_router(app: Arc<App>) -> Router {
    Router::new()
        .route("/", get(|| async { text(HTML, OPERATOR_HTML) }))
        .route("/operator.js", get(|| async { text(JS, OPERATOR_JS) }))
        .route("/style.css", get(|| async { text(CSS, STYLE_CSS) }))
        .route("/api/op/bots", get(op_bots))
        .route("/api/op/allow", post(op_allow))
        .route("/api/op/deny", post(op_deny))
        .route("/api/op/open", post(op_open))
        .route("/api/op/end", post(op_end))
        .route("/api/op/stop_all", post(op_stop_all))
        .route("/api/op/selftest", post(op_selftest))
        .layer(middleware::from_fn_with_state(app.clone(), op_auth))
        .layer(middleware::from_fn(security_headers))
        .with_state(app)
}

fn unauthorized() -> Response {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(header::WWW_AUTHENTICATE, "Basic realm=\"omnibot operator\", charset=\"UTF-8\"")
        .body(Body::empty())
        .expect("static response")
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// HTTP Basic against the argon2 hash (the user name is ignored). A verified
/// header is remembered, so the page's polling doesn't run argon2 each time.
/// State-changing requests must also come from the operator page's origin.
async fn op_auth(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let Some(auth) = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).map(str::to_owned) else {
        return unauthorized();
    };
    let cached = app.op_verified.lock().unwrap_or_else(|e| e.into_inner()).as_deref().is_some_and(|c| ct_eq(c.as_bytes(), auth.as_bytes()));
    if !cached {
        let hash = app.op_hash.clone();
        let header_value = auth.clone();
        let ok = tokio::task::spawn_blocking(move || verify_basic(&header_value, &hash)).await.unwrap_or(false);
        if !ok {
            log::warn!("operator: wrong password");
            tokio::time::sleep(Duration::from_millis(500)).await;
            return unauthorized();
        }
        *app.op_verified.lock().unwrap_or_else(|e| e.into_inner()) = Some(auth);
    }
    if req.method() != axum::http::Method::GET && !same_origin(req.headers()) {
        return json_error(StatusCode::FORBIDDEN, "bad origin");
    }
    next.run(req).await
}

fn verify_basic(header_value: &str, hash: &str) -> bool {
    let Some(b64) = header_value.strip_prefix("Basic ") else { return false };
    let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else { return false };
    let Ok(s) = String::from_utf8(raw) else { return false };
    let Some((_, password)) = s.split_once(':') else { return false };
    verify_password(password, hash)
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    let Ok(parsed) = PasswordHash::new(hash) else { return false };
    argon2::Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok()
}

pub fn hash_password(password: &str) -> anyhow::Result<String> {
    use argon2::password_hash::{PasswordHasher, SaltString};
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).map_err(|e| anyhow::anyhow!("random: {e}"))?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(argon2::Argon2::default().hash_password(password.as_bytes(), &salt).map_err(|e| anyhow::anyhow!("{e}"))?.to_string())
}

async fn op_bots(State(app): State<Arc<App>>) -> Response {
    Json(app.reg().op_views(Instant::now())).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BotReq {
    bot: u8,
}

async fn op_allow(State(app): State<Arc<App>>, Json(req): Json<BotReq>) -> Response {
    let mut reg = app.reg();
    let result = reg.op_allow(req.bot, Instant::now());
    if let Ok(ended) = &result {
        log::info!("operator: allowed the request for bot {}", req.bot);
        app.ended(ended.clone());
    }
    drop(reg);
    match result {
        Ok(_) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(AllowError::UnknownBot) => json_error(StatusCode::NOT_FOUND, "no such bot"),
        Err(AllowError::NoRequest) => json_error(StatusCode::CONFLICT, "nobody is waiting (they gave up, or it timed out)"),
        Err(AllowError::Offline) => json_error(StatusCode::CONFLICT, "the bot is offline"),
        Err(AllowError::Testing) => json_error(StatusCode::CONFLICT, "the bot is being tested"),
    }
}

async fn op_deny(State(app): State<Arc<App>>, Json(req): Json<BotReq>) -> Response {
    let ok = app.reg().op_deny(req.bot, Instant::now());
    if ok {
        log::info!("operator: denied the request for bot {}", req.bot);
    }
    Json(serde_json::json!({ "ok": ok })).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenReq {
    bot: u8,
    open: bool,
}

/// Open: phones get the bot without asking. Back to closed on restart.
async fn op_open(State(app): State<Arc<App>>, Json(req): Json<OpenReq>) -> Response {
    if !app.reg().op_set_open(req.bot, req.open) {
        return json_error(StatusCode::NOT_FOUND, "no such bot");
    }
    log::info!("operator: bot {} {}", req.bot, if req.open { "open" } else { "closed: requests need an answer" });
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn op_end(State(app): State<Arc<App>>, Json(req): Json<BotReq>) -> Response {
    let mut reg = app.reg();
    let ended = reg.op_end(req.bot, Instant::now());
    if ended {
        app.ended(vec![(req.bot, EndReason::Operator)]);
    }
    drop(reg);
    Json(serde_json::json!({ "ok": ended })).into_response()
}

async fn op_stop_all(State(app): State<Arc<App>>) -> Response {
    app.stop_all();
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelfTestReq {
    bot: u8,
    /// One motor, one direction for 2 s (0-5: motor step/2, forward if even);
    /// absent: every wheel in turn.
    #[serde(default)]
    step: Option<u8>,
}

/// The motor self-test: each wheel forward and reverse in turn, about 10 s,
/// or one wheel one way. SELFTEST goes out under the registry's lock, so no
/// lease can slip in between the check and the send.
async fn op_selftest(State(app): State<Arc<App>>, Json(req): Json<SelfTestReq>) -> Response {
    if req.step.is_some_and(|s| s >= omnibot_proto::bot::SELFTEST_STEPS) {
        return json_error(StatusCode::BAD_REQUEST, "no such step");
    }
    let mut reg = app.reg();
    let result = reg.op_self_test(req.bot, req.step, Instant::now());
    if result.is_ok() {
        match req.step {
            Some(s) => log::info!("operator: motor {} {} on bot {}", s / 2, if s % 2 == 0 { "forward" } else { "reverse" }, req.bot),
            None => log::info!("operator: self-test on bot {}", req.bot),
        }
        app.send(WebMsg::SelfTest { bot: req.bot, step: req.step });
    }
    drop(reg);
    match result {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(TestError::UnknownBot) => json_error(StatusCode::NOT_FOUND, "no such bot"),
        Err(TestError::Offline) => json_error(StatusCode::CONFLICT, "the bot is offline"),
        Err(TestError::Leased) => json_error(StatusCode::CONFLICT, "someone is driving it: end their turn first"),
        Err(TestError::Running) => json_error(StatusCode::CONFLICT, "a self-test is already running"),
    }
}

/// A registry with the OS random generator, for main.
pub fn new_registry(bots: &[(u8, String)], limits: crate::registry::Limits) -> Registry {
    Registry::new(bots, limits, os_rng(), Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::Limits;

    #[test]
    fn stop_all_ends_every_session_and_their_drives() {
        let (tx, mut rx) = mpsc::channel(64);
        let mut reg = new_registry(&[(1, "Red".into()), (2, "Blue".into())], Limits::default());
        reg.set_online(1, true);
        reg.set_online(2, true);
        let app = App::new(reg, tx, String::new());
        let claim = |id: u8| {
            let mut r = app.reg();
            r.op_set_open(id, true);
            r.request(id, None, Instant::now()).unwrap().0
        };
        let (a, b) = (claim(1), claim(2));
        let drive = [10u8, 0, 0];
        assert!(matches!(on_input(&app, &a, 1, &drive, &mut None), Input::Ok));
        assert!(matches!(rx.try_recv(), Ok(WebMsg::Drive { bot: 1, .. })));

        app.stop_all();
        let sent: Vec<WebMsg> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(matches!(sent[..], [WebMsg::Stop { bot: 1 }, WebMsg::Stop { bot: 2 }, WebMsg::StopAll]), "{sent:?}");
        let reg = app.reg();
        assert_eq!((reg.validate(&a), reg.validate(&b)), (None, None));
        drop(reg);

        // The phones keep sending: nothing more reaches omnibot-cmd, and their pages are told.
        assert!(matches!(on_input(&app, &a, 1, &drive, &mut None), Input::LeaseGone));
        assert!(matches!(on_input(&app, &b, 2, &drive, &mut None), Input::LeaseGone));
        assert!(rx.try_recv().is_err());
    }
}
