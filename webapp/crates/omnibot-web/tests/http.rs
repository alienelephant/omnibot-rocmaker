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

fn code_of(app: &App, bot: u8) -> String {
    app.reg.lock().unwrap().op_views(Instant::now()).into_iter().find(|v| v.id == bot).unwrap().code
}

fn claim_req(bot: u8, code: &str, origin: Option<&str>, cookie: Option<&str>) -> Request<Body> {
    let mut r = Request::post("/api/claim").header(header::HOST, HOST).header(header::CONTENT_TYPE, "application/json");
    if let Some(o) = origin {
        r = r.header(header::ORIGIN, o);
    }
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    r.body(Body::from(format!(r#"{{"bot":{bot},"code":"{code}"}}"#))).unwrap()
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
async fn claim_needs_our_origin_and_the_right_code() {
    let (app, _rx) = app();
    let r = user_router(app.clone());
    let code = code_of(&app, 1);
    // No Origin, or someone else's: refused before the code is even looked at.
    assert_eq!(r.clone().oneshot(claim_req(1, &code, None, None)).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(r.clone().oneshot(claim_req(1, &code, Some("http://evil.example"), None)).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(&app, 1), code, "nothing consumed");
    // Not 6 digits.
    assert_eq!(r.clone().oneshot(claim_req(1, "12ab56", Some(ORIGIN), None)).await.unwrap().status(), StatusCode::BAD_REQUEST);
    // Wrong.
    let wrong = if code == "000000" { "000001" } else { "000000" };
    let res = r.clone().oneshot(claim_req(1, wrong, Some(ORIGIN), None)).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(body_json(res).await["error"], "wrong code");
    // Offline bot.
    assert_eq!(r.clone().oneshot(claim_req(2, &code_of(&app, 2), Some(ORIGIN), None)).await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
    // Right.
    let res = r.clone().oneshot(claim_req(1, &code, Some(ORIGIN), None)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let cookie = res.headers()[header::SET_COOKIE].to_str().unwrap().to_owned();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict") && cookie.contains("Path=/"));
    // Now busy for anyone else.
    assert_eq!(r.clone().oneshot(claim_req(1, &code_of(&app, 1), Some(ORIGIN), None)).await.unwrap().status(), StatusCode::CONFLICT);
    // The list shows it as mine, with the cookie.
    let token = cookie.split(';').next().unwrap();
    let res = r.oneshot(Request::get("/api/bots").header(header::COOKIE, token).body(Body::empty()).unwrap()).await.unwrap();
    let bots = body_json(res).await;
    assert_eq!(bots[0]["mine"], true);
    assert_eq!(bots[1]["mine"], false);
}

#[tokio::test]
async fn release_stops_the_bot() {
    let (app, mut rx) = app();
    let r = user_router(app.clone());
    let res = r.clone().oneshot(claim_req(1, &code_of(&app, 1), Some(ORIGIN), None)).await.unwrap();
    let token = res.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_owned();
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
    assert_eq!(bots[0]["code"].as_str().unwrap().len(), 6);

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

#[test]
fn password_hashes_verify() {
    let h = cheap_hash("hunter2hunter2");
    assert!(omnibot_web::app::verify_password("hunter2hunter2", &h));
    assert!(!omnibot_web::app::verify_password("hunter2hunter3", &h));
    assert!(!omnibot_web::app::verify_password("x", "not a hash"));
}
