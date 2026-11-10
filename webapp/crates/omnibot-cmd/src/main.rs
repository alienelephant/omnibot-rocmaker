//! omnibot-cmd [--config /etc/omnibot/cmd.toml]
//!
//! Logs with RUST_LOG (default info).

use anyhow::Result;
use omnibot_cmd::config::Config;
use std::path::PathBuf;
use tokio::signal::unix::{signal, SignalKind};

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let mut path = PathBuf::from("/etc/omnibot/cmd.toml");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => path = args.next().map(PathBuf::from).unwrap_or(path),
            "-h" | "--help" => {
                println!("omnibot-cmd [--config /etc/omnibot/cmd.toml]");
                return Ok(());
            }
            other => anyhow::bail!("unknown argument {other}"),
        }
    }
    let cfg = Config::load(&path)?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(async {
        let mut term = signal(SignalKind::terminate())?;
        let shutdown = async move {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
        };
        omnibot_cmd::server::run(cfg, None, shutdown).await
    })
}
