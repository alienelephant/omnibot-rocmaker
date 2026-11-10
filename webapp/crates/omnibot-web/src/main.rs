//! omnibot-web [--config /etc/omnibot/web.toml]
//! omnibot-web hash-password        (reads the password from stdin)
//!
//! Logs with RUST_LOG (default info).

use anyhow::Result;
use std::io::BufRead;
use std::path::PathBuf;
use tokio::signal::unix::{signal, SignalKind};

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let mut path = PathBuf::from("/etc/omnibot/web.toml");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => path = args.next().map(PathBuf::from).unwrap_or(path),
            "hash-password" => {
                eprintln!("operator password (then Enter):");
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                let pw = line.trim_end_matches(['\r', '\n']);
                if pw.len() < 12 {
                    anyhow::bail!("use at least 12 characters");
                }
                println!("{}", omnibot_web::app::hash_password(pw)?);
                return Ok(());
            }
            "-h" | "--help" => {
                println!("omnibot-web [--config /etc/omnibot/web.toml]\nomnibot-web hash-password");
                return Ok(());
            }
            other => anyhow::bail!("unknown argument {other}"),
        }
    }
    let cfg = omnibot_web::config::Config::load(&path)?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    rt.block_on(async {
        let mut term = signal(SignalKind::terminate())?;
        let shutdown = async move {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
        };
        omnibot_web::run(cfg, shutdown).await
    })
}
