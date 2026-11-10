//! omnibot-cmd end to end, over real sockets: a simulated bot on UDP, a web
//! client on the Unix socket.

use omnibot_cmd::config::{BotConfig, Config};
use omnibot_proto::bot::{self, BotState, Drive, Status, StopReason};
use omnibot_proto::ipc::{CmdMsg, WebMsg};
use roclink::{Node, RxKind};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UdpSocket, UnixStream};
use tokio::sync::oneshot;
use tokio::time::timeout;

const NET: u8 = 0x4F;
const GW: u16 = 0xFF01;
const KEY1: &str = "D158B5F4B078CE56DAFB6F3D64B00EDF"; // provision.py --demo --net 4F 1
const KEY1_BYTES: [u8; 16] = [
    0xD1, 0x58, 0xB5, 0xF4, 0xB0, 0x78, 0xCE, 0x56, 0xDA, 0xFB, 0x6F, 0x3D, 0x64, 0xB0, 0x0E, 0xDF,
];
const T: Duration = Duration::from_secs(2);

async fn read_cmd(s: &mut UnixStream) -> CmdMsg {
    let mut t = [0u8; 1];
    timeout(T, s.read_exact(&mut t)).await.expect("a message from omnibot-cmd").unwrap();
    let mut m = vec![t[0]; CmdMsg::len_for(t[0]).expect("a known type")];
    timeout(T, s.read_exact(&mut m[1..])).await.unwrap().unwrap();
    CmdMsg::decode(&m).expect("a valid message")
}

async fn bot_recv(sock: &UdpSocket, node: &mut Node) -> roclink::Rx {
    let mut buf = [0u8; 300];
    let n = timeout(T, sock.recv(&mut buf)).await.expect("a frame for the bot").unwrap();
    node.receive(&buf[..n])
}

#[tokio::test]
async fn bot_joins_reports_and_is_driven() {
    let dir = tempfile::tempdir().unwrap();
    let key_file = dir.path().join("bot1.key");
    std::fs::write(&key_file, KEY1).unwrap();
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let my_uid = std::fs::metadata(&key_file).unwrap().uid();
    let socket = dir.path().join("cmd.sock");
    let cfg = Config {
        udp_bind: "127.0.0.1:0".parse().unwrap(),
        socket: socket.clone(),
        web_uid: my_uid,
        state_file: dir.path().join("cmd.state"),
        net: NET,
        gateway_addr: GW,
        session_lifetime_s: 3600,
        heartbeat_s: 10,
        bots: vec![BotConfig { id: 1, key_file }],
    };

    let (ready_tx, ready_rx) = oneshot::channel();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(omnibot_cmd::server::run(cfg, Some(ready_tx), async {
        let _ = stop_rx.await;
    }));
    let gw_addr = timeout(T, ready_rx).await.unwrap().unwrap();

    // The web client.
    let mut web = UnixStream::connect(&socket).await.unwrap();

    // The bot joins.
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    sock.connect(gw_addr).await.unwrap();
    let mut node = Node::new(NET, 1, GW, &KEY1_BYTES, 0, 100, 1).unwrap();
    sock.send(&node.join().unwrap()).await.unwrap();
    let rx = bot_recv(&sock, &mut node).await;
    assert_eq!(rx.kind(), RxKind::Join, "{rx:?}");
    assert_eq!(read_cmd(&mut web).await, CmdMsg::Online { bot: 1 });

    // Its first STATUS reaches the web.
    let st = Status { state: BotState::Idle, rssi: -55, cmd_age_ms: 255, faults: 0, duty: [0; 3] };
    sock.send(&node.data(bot::SCHEMA_STATUS, &st.encode(), false).unwrap()).await.unwrap();
    assert_eq!(read_cmd(&mut web).await, CmdMsg::Status { bot: 1, status: st });

    // The web drives it.
    let d = Drive::new(10, 90, -30);
    web.write_all(&WebMsg::Drive { bot: 1, drive: d }.encode()).await.unwrap();
    let rx = bot_recv(&sock, &mut node).await;
    assert_eq!(rx.kind(), RxKind::Data);
    assert_eq!(rx.schema(), bot::SCHEMA_DRIVE);
    assert_eq!(Drive::decode(rx.payload()), Some(d));

    // A malformed message closes the web connection, and that stops the bot.
    web.write_all(&[0x01, 1, 0x7F, 0, 0, 0, 0, 0]).await.unwrap(); // vx 127: out of range
    let rx = bot_recv(&sock, &mut node).await;
    assert_eq!(rx.schema(), bot::SCHEMA_STOP);
    assert_eq!(rx.payload(), &[StopReason::LeaseEnded as u8]);
    let mut b = [0u8; 1];
    assert_eq!(timeout(T, web.read(&mut b)).await.unwrap().unwrap(), 0, "connection closed");

    let _ = stop_tx.send(());
    timeout(T, server).await.unwrap().unwrap().unwrap();
    assert!(!socket.exists(), "socket removed on shutdown");
    let mode = std::fs::metadata(dir.path().join("cmd.state")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}
