//! The I/O around [`Core`]: the bots' UDP socket, omnibot-web's Unix socket,
//! and a 50 ms tick, all on one task that owns the core (no locks).

use crate::config::Config;
use crate::core::{Core, Out};
use crate::state::StateFile;
use anyhow::{Context, Result};
use omnibot_proto::ipc::{CmdMsg, WebMsg, WEB_MSG_LEN};
use roclink::Gateway;
use std::future::Future;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UdpSocket, UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc, oneshot};

const TICK: Duration = Duration::from_millis(50);
const MAX_WEB_CLIENTS: usize = 4;

enum WebEvent {
    Connected,
    Msg(WebMsg),
    Gone,
}

fn random_u32() -> u32 {
    let mut b = [0u8; 4];
    getrandom::getrandom(&mut b).expect("the OS random generator");
    u32::from_le_bytes(b)
}

/// Builds the gateway: restores state, enrols the configured bots, starts.
pub fn gateway(cfg: &Config) -> Result<Gateway> {
    let state = StateFile::new(&cfg.state_file);
    let saver = state.clone();
    let mut gw = Gateway::new(
        cfg.net,
        cfg.gateway_addr,
        cfg.session_lifetime_s,
        cfg.heartbeat_s,
        Box::new(move |bytes| match saver.save(bytes) {
            Ok(()) => true,
            Err(e) => {
                log::error!("cannot store the state: {e}");
                false
            }
        }),
    )
    .map_err(|e| anyhow::anyhow!("roclink setup: {e}"))?;
    match state.load().context("reading the state file")? {
        Some(bytes) => {
            gw.import(&bytes).map_err(|e| anyhow::anyhow!("state file is corrupt: {e}"))?;
            log::info!("restored peer records from {}", cfg.state_file.display());
        }
        None => log::info!("no state at {}: enrolling the bots fresh", cfg.state_file.display()),
    }
    for b in &cfg.bots {
        let key = b.key()?;
        let added = gw.enroll(b.id as u16, &key, 0).map_err(|e| anyhow::anyhow!("enrolling bot {}: {e}", b.id))?;
        if added {
            log::info!("bot {}: enrolled", b.id);
        }
    }
    gw.start(random_u32()).map_err(|e| anyhow::anyhow!("starting the gateway: {e}"))?;
    Ok(gw)
}

fn bind_unix(path: &Path) -> Result<UnixListener> {
    if path.exists() {
        std::fs::remove_file(path).with_context(|| format!("removing stale {}", path.display()))?;
    }
    let l = UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
    // The directory (systemd RuntimeDirectory, 0750 botcmd:omnibot) limits who
    // can reach it; the peer uid check below decides who may talk.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
    Ok(l)
}

/// Runs until `shutdown` resolves. `ready` gets the bound UDP address.
pub async fn run(
    cfg: Config,
    ready: Option<oneshot::Sender<SocketAddr>>,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let gw = gateway(&cfg)?;
    let ids: Vec<u8> = cfg.bots.iter().map(|b| b.id).collect();
    let mut core = Core::new(gw, &ids, cfg.session_lifetime_s, cfg.heartbeat_s, random_u32(), Instant::now());

    let udp = UdpSocket::bind(cfg.udp_bind).await.with_context(|| format!("binding UDP {}", cfg.udp_bind))?;
    let listener = bind_unix(&cfg.socket)?;
    log::info!(
        "net 0x{:02X}, gateway {:04X}, UDP {}, web socket {} (uid {}), {} bot(s)",
        cfg.net,
        cfg.gateway_addr,
        udp.local_addr()?,
        cfg.socket.display(),
        cfg.web_uid,
        ids.len()
    );
    if let Some(r) = ready {
        let _ = r.send(udp.local_addr()?);
    }

    let (ev_tx, mut ev_rx) = mpsc::channel::<WebEvent>(256);
    let (bcast, _) = broadcast::channel::<CmdMsg>(256);
    tokio::spawn(accept_web(listener, cfg.web_uid, ev_tx, bcast.clone()));

    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut buf = [0u8; 2048];
    tokio::pin!(shutdown);
    loop {
        let out = tokio::select! {
            r = udp.recv_from(&mut buf) => match r {
                Ok((n, from)) => core.on_udp(&buf[..n], from, Instant::now()),
                Err(e) => { log::warn!("UDP receive: {e}"); Vec::new() }
            },
            Some(ev) = ev_rx.recv() => match ev {
                WebEvent::Connected => core.snapshot(),
                WebEvent::Msg(m) => core.on_web(m, Instant::now()),
                WebEvent::Gone => core.on_web_gone(Instant::now()),
            },
            _ = tick.tick() => core.tick(Instant::now()),
            _ = &mut shutdown => {
                log::info!("shutting down: stopping all bots");
                let out = core.on_shutdown(Instant::now());
                dispatch(&udp, &bcast, out).await;
                break;
            }
        };
        dispatch(&udp, &bcast, out).await;
    }
    let _ = std::fs::remove_file(&cfg.socket);
    Ok(())
}

async fn dispatch(udp: &UdpSocket, bcast: &broadcast::Sender<CmdMsg>, out: Vec<Out>) {
    for o in out {
        match o {
            Out::Udp(to, frame) => {
                if let Err(e) = udp.send_to(&frame, to).await {
                    log::warn!("UDP send to {to}: {e}");
                }
            }
            Out::Web(m) => {
                let _ = bcast.send(m); // no web client: nobody to tell
            }
        }
    }
}

async fn accept_web(listener: UnixListener, web_uid: u32, ev: mpsc::Sender<WebEvent>, bcast: broadcast::Sender<CmdMsg>) {
    let clients = std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_WEB_CLIENTS));
    loop {
        let stream = match listener.accept().await {
            Ok((s, _)) => s,
            Err(e) => {
                log::warn!("web socket accept: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let uid = match stream.peer_cred() {
            Ok(c) => c.uid(),
            Err(e) => {
                log::warn!("web socket: no peer credentials: {e}");
                continue;
            }
        };
        if uid != web_uid {
            log::warn!("web socket: refused uid {uid} (only {web_uid} may connect)");
            continue;
        }
        let Ok(permit) = clients.clone().try_acquire_owned() else {
            log::warn!("web socket: too many clients");
            continue;
        };
        let ev = ev.clone();
        let brx = bcast.subscribe();
        tokio::spawn(async move {
            serve_web(stream, ev, brx).await;
            drop(permit);
        });
    }
}

/// One web client: a reader (fixed 8-byte messages, strictly decoded; the
/// first malformed one closes the connection) and a writer (status out).
async fn serve_web(stream: UnixStream, ev: mpsc::Sender<WebEvent>, mut brx: broadcast::Receiver<CmdMsg>) {
    log::info!("web client connected");
    let (mut r, mut w) = stream.into_split();
    let writer = tokio::spawn(async move {
        loop {
            match brx.recv().await {
                Ok(m) => {
                    if w.write_all(&m.encode()).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => log::warn!("web client slow: {n} messages skipped"),
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    let _ = ev.send(WebEvent::Connected).await;
    let mut m = [0u8; WEB_MSG_LEN];
    loop {
        if r.read_exact(&mut m).await.is_err() {
            break;
        }
        match WebMsg::decode(&m) {
            Some(msg) => {
                if ev.send(WebEvent::Msg(msg)).await.is_err() {
                    break;
                }
            }
            None => {
                log::warn!("web client sent a malformed message {m:02X?}: disconnecting");
                break;
            }
        }
    }
    writer.abort();
    let _ = ev.send(WebEvent::Gone).await;
    log::info!("web client disconnected");
}
