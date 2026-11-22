//! The HTTP surface, against the routers directly.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use omnibot_proto::ipc::WebMsg;
use omnibot_web::app::{operator_router, user_router, App};
use omnibot_web::registry::{Limits, Registry};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc;
use tower::ServiceExt;

const HOST: &str = "10.42.1.1";
const ORIGIN: &str = "http://10.42.1.1";
const OP_PASSWORD: &str = "correct horse battery";

/// A cheap argon2 hash, so the tests don't spend seconds per verify.
fn cheap_hash(pw: &str) -> String {
    use argon2::password_hash::{PasswordHasher, SaltString};
    let params = argon2::Params::new(8, 1, 1, None).unwrap();
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    a.hash_password(pw.as_bytes(), &SaltString::encode_b64(b"0123456789abcdef").unwrap()).unwrap().to_string()
}

fn app() -> (Arc<App>, mpsc::Receiver<WebMsg>) {
    let mut reg = Registry::new(&[(1, "Red".into()), (2, "Blue".into())], Limits::default(), omnibot_web::registry::os_rng(), Instant::now());
    reg.set_online(1, true);
    let (tx, rx) = mpsc::channel(16);
    (App::new(reg, tx, cheap_hash(OP_PASSWORD)), rx)
}

fn request_req(bot: u8, origin: Option<&str>, cookie: Option<&str>) -> Request<Body> {
    let mut r = Request::post("/api/request").header(header::HOST, HOST).header(header::CONTENT_TYPE, "application/json");
    if let Some(o) = origin {
        r = r.header(header::ORIGIN, o);
    }
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    r.body(Body::from(format!(r#"{{"bot":{bot}}}"#))).unwrap()
}

const OP_HOST: &str = "192.168.8.50:8081";
const OP_ORIGIN: &str = "http://192.168.8.50:8081";

fn op_post(path: &str, body: &str) -> Request<Body> {
    Request::post(path)
        .header(header::HOST, OP_HOST)
        .header(header::ORIGIN, OP_ORIGIN)
        .header(header::AUTHORIZATION, basic(OP_PASSWORD))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn op_get_bots() -> Request<Body> {
    Request::get("/api/op/bots").header(header::AUTHORIZATION, basic(OP_PASSWORD)).body(Body::empty()).unwrap()
}

fn session(res: &axum::response::Response) -> String {
    res.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_owned()
}

async fn body_json(res: axum::response::Response) -> serde_json::Value {
    let b = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&b).unwrap()
}

#[tokio::test]
async fn pages_carry_a_strict_csp() {
    let (app, _rx) = app();
    let res = user_router(app).oneshot(Request::get("/").header(header::HOST, HOST).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let csp = res.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(csp.contains("default-src 'none'"));
    assert!(csp.contains("script-src 'self'"));
    assert!(csp.contains("connect-src 'self' ws://10.42.1.1"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert_eq!(res.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
}

#[tokio::test]
async fn connectivity_checks_say_online() {
    let (app, _rx) = app();
    let r = user_router(app.clone());
    let res = r.clone().oneshot(Request::get("/generate_204").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let res = r.clone().oneshot(Request::get("/hotspot-detect.html").body(Body::empty()).unwrap()).await.unwrap();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert!(std::str::from_utf8(&body).unwrap().contains("<BODY>Success</BODY>"));
    // Anything else goes to the app.
    let res = r.oneshot(Request::get("/some/where").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_request_waits_for_the_operator() {
    let (app, _rx) = app();
    let r = user_router(app.clone());
    let op = operator_router(app.clone());
    // No Origin, or someone else's: refused, nothing asked.
    assert_eq!(r.clone().oneshot(request_req(1, None, None)).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(r.clone().oneshot(request_req(1, Some("http://evil.example"), None)).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert!(body_json(op.clone().oneshot(op_get_bots()).await.unwrap()).await[0]["request"].is_null());
    // Offline bot.
    assert_eq!(r.clone().oneshot(request_req(2, Some(ORIGIN), None)).await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
    // Asked: a session, a ticket, and no lease yet.
    let res = r.clone().oneshot(request_req(1, Some(ORIGIN), None)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let cookie = res.headers()[header::SET_COOKIE].to_str().unwrap().to_owned();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict") && cookie.contains("Path=/"));
    let token = session(&res);
    let body = body_json(res).await;
    assert_eq!(body["driving"], false);
    let ticket = body["ticket"].as_u64().unwrap();
    // Someone else: the bot is taken.
    let res = r.clone().oneshot(request_req(1, Some(ORIGIN), None)).await.unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(res).await["error"], "someone else is waiting for this bot");
    // The operator sees it, with the same ticket.
    let bots = body_json(op.clone().oneshot(op_get_bots()).await.unwrap()).await;
    assert_eq!(bots[0]["request"]["ticket"].as_u64(), Some(ticket));
    let list = |token: String| Request::get("/api/bots").header(header::COOKIE, token).body(Body::empty()).unwrap();
    let bots = body_json(r.clone().oneshot(list(token.clone())).await.unwrap()).await;
    assert_eq!((bots[0]["ticket"].as_u64(), bots[0]["mine"].as_bool()), (Some(ticket), Some(false)));
    // Allowed: the phone's next look at the list says it's theirs.
    assert_eq!(op.clone().oneshot(op_post("/api/op/allow", r#"{"bot":1}"#)).await.unwrap().status(), StatusCode::OK);
    let bots = body_json(r.oneshot(list(token)).await.unwrap()).await;
    assert_eq!(bots[0]["mine"], true);
    assert_eq!(bots[1]["mine"], false);
    let res = op.oneshot(op_post("/api/op/allow", r#"{"bot":1}"#)).await.unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT, "nobody is waiting now");
}

#[tokio::test]
async fn deny_cancel_and_open() {
    let (app, _rx) = app();
    let r = user_router(app.clone());
    let op = operator_router(app.clone());
    let list = |token: &str| Request::get("/api/bots").header(header::COOKIE, token).body(Body::empty()).unwrap();
    // Denied: that phone is told.
    let res = r.clone().oneshot(request_req(1, Some(ORIGIN), None)).await.unwrap();
    let token = session(&res);
    assert_eq!(op.clone().oneshot(op_post("/api/op/deny", r#"{"bot":1}"#)).await.unwrap().status(), StatusCode::OK);
    assert_eq!(body_json(r.clone().oneshot(list(&token)).await.unwrap()).await[0]["answer"], "denied");
    // Asked again (a new session: the old one held nothing), then cancelled.
    let token = session(&r.clone().oneshot(request_req(1, Some(ORIGIN), Some(&token))).await.unwrap());
    let cancel = Request::post("/api/cancel").header(header::HOST, HOST).header(header::ORIGIN, ORIGIN).header(header::COOKIE, &token).body(Body::empty()).unwrap();
    assert_eq!(r.clone().oneshot(cancel).await.unwrap().status(), StatusCode::OK);
    assert!(body_json(op.clone().oneshot(op_get_bots()).await.unwrap()).await[0]["request"].is_null());
    // Open: asking gets it at once.
    assert_eq!(op.clone().oneshot(op_post("/api/op/open", r#"{"bot":9,"open":true}"#)).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(op.clone().oneshot(op_post("/api/op/open", r#"{"bot":1,"open":true}"#)).await.unwrap().status(), StatusCode::OK);
    assert_eq!(body_json(op.oneshot(op_get_bots()).await.unwrap()).await[0]["open"], true);
    let res = r.oneshot(request_req(1, Some(ORIGIN), None)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let token = session(&res);
    assert_eq!(body_json(res).await["driving"], true);
    assert_eq!(app.reg.lock().unwrap().validate(&token[13..]), Some(1));
}

#[tokio::test]
async fn release_stops_the_bot() {
    let (app, mut rx) = app();
    app.reg.lock().unwrap().op_set_open(1, true);
    let r = user_router(app.clone());
    let res = r.clone().oneshot(request_req(1, Some(ORIGIN), None)).await.unwrap();
    let token = session(&res);
    let release = |origin: &str| {
        Request::post("/api/release").header(header::HOST, HOST).header(header::ORIGIN, origin).header(header::COOKIE, &token).body(Body::empty()).unwrap()
    };
    // Cross-site: refused, the lease holds.
    assert_eq!(r.clone().oneshot(release("http://evil.example")).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert!(app.reg.lock().unwrap().validate(&token[13..]).is_some());
    let res = r.oneshot(release(ORIGIN)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers()[header::SET_COOKIE].to_str().unwrap().contains("Max-Age=0"));
    assert_eq!(rx.try_recv().unwrap(), WebMsg::Stop { bot: 1 });
}

fn basic(pw: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("op:{pw}")))
}

#[tokio::test]
async fn operator_needs_the_password() {
    let (app, mut rx) = app();
    let r = operator_router(app.clone());
    let res = r.clone().oneshot(Request::get("/api/op/bots").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert!(res.headers().contains_key(header::WWW_AUTHENTICATE));
    let res = r.clone().oneshot(Request::get("/api/op/bots").header(header::AUTHORIZATION, basic("wrong")).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = r.clone().oneshot(Request::get("/api/op/bots").header(header::AUTHORIZATION, basic(OP_PASSWORD)).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bots = body_json(res).await;
    assert_eq!(bots[0]["open"], false);

    // A state change needs the operator page's own origin too.
    let stop_all = |origin: &str| {
        Request::post("/api/op/stop_all")
            .header(header::HOST, "192.168.8.50:8081")
            .header(header::ORIGIN, origin)
            .header(header::AUTHORIZATION, basic(OP_PASSWORD))
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(r.clone().oneshot(stop_all("http://10.42.1.1")).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert!(rx.try_recv().is_err());
    assert_eq!(r.oneshot(stop_all("http://192.168.8.50:8081")).await.unwrap().status(), StatusCode::OK);
    assert_eq!(rx.try_recv().unwrap(), WebMsg::StopAll);
}

#[tokio::test]
async fn operator_self_test() {
    use omnibot_proto::bot_test::{TestOutcome, TestReport};
    use omnibot_proto::ipc::CmdMsg;
    let (app, mut rx) = app();
    let op = operator_router(app.clone());
    let selftest = |bot: u8, origin: &str| {
        Request::post("/api/op/selftest")
            .header(header::HOST, OP_HOST)
            .header(header::ORIGIN, origin)
            .header(header::AUTHORIZATION, basic(OP_PASSWORD))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(format!(r#"{{"bot":{bot}}}"#)))
            .unwrap()
    };
    app.reg.lock().unwrap().op_set_open(1, true);
    // From another origin: refused. Offline bot 2: refused.
    assert_eq!(op.clone().oneshot(selftest(1, "http://10.42.1.1")).await.unwrap().status(), StatusCode::FORBIDDEN);
    let res = op.clone().oneshot(selftest(2, OP_ORIGIN)).await.unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(res).await["error"], "the bot is offline");
    assert!(rx.try_recv().is_err());

    // Bot 1: SELFTEST goes to omnibot-cmd, and nobody can take it meanwhile.
    assert_eq!(op.clone().oneshot(selftest(1, OP_ORIGIN)).await.unwrap().status(), StatusCode::OK);
    assert_eq!(rx.try_recv().unwrap(), WebMsg::SelfTest { bot: 1, step: None });
    let user = user_router(app.clone());
    let res = user.clone().oneshot(request_req(1, Some(ORIGIN), None)).await.unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(res).await["error"], "this bot is being tested: try again in a few seconds");
    assert_eq!(op.clone().oneshot(selftest(1, OP_ORIGIN)).await.unwrap().status(), StatusCode::CONFLICT);

    // The result shows on the operator page, not to drivers; then it can be taken.
    app.from_cmd(CmdMsg::TestReport { bot: 1, report: TestReport { run: 1, outcome: TestOutcome::DriverFault { step: 3 } } });
    let res = op.clone().oneshot(Request::get("/api/op/bots").header(header::AUTHORIZATION, basic(OP_PASSWORD)).body(Body::empty()).unwrap()).await.unwrap();
    let bots = body_json(res).await;
    assert_eq!(bots[0]["testing"], false);
    assert_eq!(bots[0]["test"]["outcome"], "driver_fault");
    assert_eq!(bots[0]["test"]["step"], 3);
    assert_eq!(user.oneshot(request_req(1, Some(ORIGIN), None)).await.unwrap().status(), StatusCode::OK);
    // Someone is driving now: no self-test.
    let res = op.oneshot(selftest(1, OP_ORIGIN)).await.unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(res).await["error"], "someone is driving it: end their turn first");
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn operator_runs_one_wheel() {
    use omnibot_proto::bot_test::{TestOutcome, TestReport};
    use omnibot_proto::ipc::CmdMsg;
    let (app, mut rx) = app();
    let op = operator_router(app.clone());
    let req = |body: &str| {
        Request::post("/api/op/selftest")
            .header(header::HOST, "192.168.8.50:8081")
            .header(header::ORIGIN, "http://192.168.8.50:8081")
            .header(header::AUTHORIZATION, basic(OP_PASSWORD))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    assert_eq!(op.clone().oneshot(req(r#"{"bot":1,"step":6}"#)).await.unwrap().status(), StatusCode::BAD_REQUEST);
    assert!(rx.try_recv().is_err());
    assert_eq!(op.clone().oneshot(req(r#"{"bot":1,"step":3}"#)).await.unwrap().status(), StatusCode::OK);
    assert_eq!(rx.try_recv().unwrap(), WebMsg::SelfTest { bot: 1, step: Some(3) });
    app.from_cmd(CmdMsg::TestReport { bot: 1, report: TestReport { run: 1, outcome: TestOutcome::Passed } });
    let res = op.oneshot(Request::get("/api/op/bots").header(header::AUTHORIZATION, basic(OP_PASSWORD)).body(Body::empty()).unwrap()).await.unwrap();
    let bots = body_json(res).await;
    assert_eq!(bots[0]["test"]["outcome"], "passed");
    assert_eq!(bots[0]["test"]["only"], 3);
}

#[test]
fn password_hashes_verify() {
    let h = cheap_hash("hunter2hunter2");
    assert!(omnibot_web::app::verify_password("hunter2hunter2", &h));
    assert!(!omnibot_web::app::verify_password("hunter2hunter3", &h));
    assert!(!omnibot_web::app::verify_password("x", "not a hash"));
}
