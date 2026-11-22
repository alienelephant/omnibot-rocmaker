//! The whole Pi side, end to end: a simulated bot joins omnibot-cmd over UDP;
//! a visitor asks for it over HTTP; the operator page shows the request and
//! allows it; the visitor drives it over the WebSocket; the bot receives the DRIVE.

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use omnibot_proto::bot::{self, BotState, Drive, Status};
use roclink::{Node, RxKind};
use std::net::SocketAddr;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

const NET: u8 = 0x4F;
const GW: u16 = 0xFF01;
const KEY1: [u8; 16] = [
    0xD1, 0x58, 0xB5, 0xF4, 0xB0, 0x78, 0xCE, 0x56, 0xDA, 0xFB, 0x6F, 0x3D, 0x64, 0xB0, 0x0E, 0xDF,
];
const OP_PASSWORD: &str = "correct horse battery";
const T: Duration = Duration::from_secs(3);

fn cheap_hash(pw: &str) -> String {
    use argon2::password_hash::{PasswordHasher, SaltString};
    let params = argon2::Params::new(8, 1, 1, None).unwrap();
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    a.hash_password(pw.as_bytes(), &SaltString::encode_b64(b"0123456789abcdef").unwrap()).unwrap().to_string()
}

fn free_port(ip: &str) -> SocketAddr {
    let l = std::net::TcpListener::bind(format!("{ip}:0")).unwrap();
    l.local_addr().unwrap()
}

/// A minimal HTTP/1.1 client: (status, headers, body).
async fn http(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        req += &format!("{k}: {v}\r\n");
    }
    req += "\r\n";
    req += body;
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    timeout(T, s.read_to_end(&mut buf)).await.unwrap().unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head.to_owned(), body.to_owned())
}

async fn bot_recv(sock: &UdpSocket, node: &mut Node) -> roclink::Rx {
    let mut buf = [0u8; 300];
    loop {
        let n = timeout(T, sock.recv(&mut buf)).await.expect("a frame for the bot").unwrap();
        let rx = node.receive(&buf[..n]);
        if rx.kind() != RxKind::Drop {
            return rx;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn visitor_claims_and_drives_a_bot() {
    let dir = tempfile::tempdir().unwrap();
    let key_file = dir.path().join("bot1.key");
    std::fs::write(&key_file, "D158B5F4B078CE56DAFB6F3D64B00EDF").unwrap();
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let uid = std::fs::metadata(&key_file).unwrap().uid();
    let socket = dir.path().join("cmd.sock");

    // omnibot-cmd
    let cmd_cfg = omnibot_cmd::config::Config {
        udp_bind: "127.0.0.1:0".parse().unwrap(),
        socket: socket.clone(),
        web_uid: uid,
        state_file: dir.path().join("cmd.state"),
        net: NET,
        gateway_addr: GW,
        session_lifetime_s: 3600,
        heartbeat_s: 10,
        bots: vec![omnibot_cmd::config::BotConfig { id: 1, key_file }],
    };
    let (ready_tx, ready_rx) = oneshot::channel();
    tokio::spawn(omnibot_cmd::server::run(cmd_cfg, Some(ready_tx), std::future::pending()));
    let gw_addr = timeout(T, ready_rx).await.unwrap().unwrap();

    // The bot joins and reports.
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    sock.connect(gw_addr).await.unwrap();
    let mut node = Node::new(NET, 1, GW, &KEY1, 0, 100, 1).unwrap();
    sock.send(&node.join().unwrap()).await.unwrap();
    assert_eq!(bot_recv(&sock, &mut node).await.kind(), RxKind::Join);
    let st = Status { state: BotState::Idle, rssi: -48, cmd_age_ms: 255, faults: 0, duty: [0; 3] };
    sock.send(&node.data(bot::SCHEMA_STATUS, &st.encode(), false).unwrap()).await.unwrap();

    // omnibot-web
    let listen = free_port("127.0.0.1");
    let op = free_port("127.0.0.2");
    let web_cfg: omnibot_web::config::Config = toml::from_str(&format!(
        r#"
        listen = "{listen}"
        operator_listen = "{op}"
        cmd_socket = "{}"
        operator_password_hash = "{}"
        [[bot]]
        id = 1
        name = "Red"
        "#,
        socket.display(),
        cheap_hash(OP_PASSWORD)
    ))
    .unwrap();
    web_cfg.validate().unwrap();
    tokio::spawn(omnibot_web::run(web_cfg, std::future::pending()));

    // Wait for the web app to see the bot online.
    let deadline = tokio::time::Instant::now() + T;
    loop {
        if let Ok(Ok(_)) = timeout(Duration::from_millis(200), TcpStream::connect(listen)).await {
            let (_, _, body) = http(listen, "GET", "/api/bots", &[], "").await;
            let bots: serde_json::Value = serde_json::from_str(&body).unwrap();
            if bots[0]["online"] == true {
                break;
            }
        }
        assert!(tokio::time::Instant::now() < deadline, "the web app never saw the bot online");
        sleep(Duration::from_millis(50)).await;
    }

    // The visitor asks for bot 1.
    let origin = format!("http://{listen}");
    let (status, head, _) = http(listen, "POST", "/api/request", &[("Origin", &origin), ("Content-Type", "application/json")], r#"{"bot":1}"#).await;
    assert_eq!(status, 200, "{head}");

    // The operator page, with the password, shows the request; the operator allows it.
    let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("op:{OP_PASSWORD}")));
    let (status, _, _) = http(op, "GET", "/api/op/bots", &[], "").await;
    assert_eq!(status, 401);
    let (status, _, body) = http(op, "GET", "/api/op/bots", &[("Authorization", &auth)], "").await;
    assert_eq!(status, 200);
    assert!(serde_json::from_str::<serde_json::Value>(&body).unwrap()[0]["request"]["ticket"].is_u64(), "{body}");
    let op_origin = format!("http://{op}");
    let (status, _, body) = http(op, "POST", "/api/op/allow", &[("Authorization", &auth), ("Origin", &op_origin), ("Content-Type", "application/json")], r#"{"bot":1}"#).await;
    assert_eq!(status, 200, "{body}");
    let cookie = head
        .lines()
        .find_map(|l| l.strip_prefix("set-cookie: ").or_else(|| l.strip_prefix("Set-Cookie: ")))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let ws_req = |origin: Option<&str>, cookie: Option<&str>| {
        let mut r = format!("ws://{listen}/ws/drive").into_client_request().unwrap();
        if let Some(o) = origin {
            r.headers_mut().insert("Origin", o.parse().unwrap());
        }
        if let Some(c) = cookie {
            r.headers_mut().insert("Cookie", c.parse().unwrap());
        }
        r
    };
    // Refused: another origin, and no lease.
    assert!(tokio_tungstenite::connect_async(ws_req(Some("http://evil.example"), Some(&cookie))).await.is_err());
    assert!(tokio_tungstenite::connect_async(ws_req(Some(&origin), None)).await.is_err());

    // The drive page connects.
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_req(Some(&origin), Some(&cookie))).await.unwrap();
    let hello = timeout(T, ws.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(hello, Message::Binary(vec![0x91, 1].into()));
    let online = timeout(T, ws.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(online, Message::Binary(vec![0x82, 1].into()));

    // Drive: full throttle forward, a little rotation.
    ws.send(Message::Binary(vec![0, 90, (-10i8) as u8].into())).await.unwrap();
    let rx = bot_recv(&sock, &mut node).await;
    assert_eq!(rx.schema(), bot::SCHEMA_DRIVE);
    assert_eq!(Drive::decode(rx.payload()), Some(Drive::new(0, 90, -10)));

    // The page speaks only binary: a text message ends the session, and the bot stops.
    ws.send(Message::Text("hello".into())).await.unwrap();
    let rx = bot_recv(&sock, &mut node).await;
    assert_eq!(rx.schema(), bot::SCHEMA_STOP);
}
