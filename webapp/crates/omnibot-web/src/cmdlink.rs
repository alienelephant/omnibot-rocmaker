//! The connection to omnibot-cmd: commands out, bot status in. Reconnects on
//! its own; while it's down every bot shows offline and commands are dropped
//! (a stale DRIVE delivered later would be worse than none).

use crate::app::App;
use omnibot_proto::ipc::{CmdMsg, WebMsg};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

pub async fn run(path: PathBuf, app: Arc<App>, mut rx: mpsc::Receiver<WebMsg>) {
    let mut backoff = Duration::from_millis(250);
    loop {
        let stream = match UnixStream::connect(&path).await {
            Ok(s) => s,
            Err(e) => {
                log::warn!("omnibot-cmd at {}: {e}; retrying", path.display());
                while rx.try_recv().is_ok() {} // drop what piled up
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(5));
                continue;
            }
        };
        log::info!("connected to omnibot-cmd");
        backoff = Duration::from_millis(250);
        let (mut r, mut w) = stream.into_split();
        let reader_app = app.clone();
        let mut reader = tokio::spawn(async move {
            loop {
                let mut t = [0u8; 1];
                if r.read_exact(&mut t).await.is_err() {
                    return;
                }
                let Some(len) = CmdMsg::len_for(t[0]) else {
                    log::error!("omnibot-cmd sent unknown message type 0x{:02X}", t[0]);
                    return;
                };
                let mut m = vec![t[0]; len];
                if r.read_exact(&mut m[1..]).await.is_err() {
                    return;
                }
                match CmdMsg::decode(&m) {
                    Some(msg) => reader_app.from_cmd(msg),
                    None => {
                        log::error!("omnibot-cmd sent a malformed message {m:02X?}");
                        return;
                    }
                }
            }
        });
        loop {
            tokio::select! {
                m = rx.recv() => {
                    let Some(m) = m else { return };
                    if w.write_all(&m.encode()).await.is_err() {
                        break;
                    }
                }
                _ = &mut reader => break,
            }
        }
        reader.abort();
        log::warn!("lost omnibot-cmd");
        app.cmd_lost();
    }
}
