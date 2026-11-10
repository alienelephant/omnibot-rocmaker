//! /etc/omnibot/web.toml (see web.example.toml).

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::registry::Limits;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Where phones reach the app: the Pi's address on the AP, port 80.
    pub listen: SocketAddr,
    /// The operator page: the Pi's Ethernet address, or 127.0.0.1 (SSH tunnel).
    /// Never the AP address.
    pub operator_listen: SocketAddr,
    /// omnibot-cmd's socket.
    pub cmd_socket: PathBuf,
    /// argon2 hash of the operator password (omnibot-web hash-password).
    pub operator_password_hash: String,
    #[serde(default = "default_idle")]
    pub idle_timeout_s: u64,
    /// 0 = no limit.
    #[serde(default = "default_max_drive")]
    pub max_drive_s: u64,
    #[serde(default = "default_code_ttl")]
    pub code_ttl_s: u64,
    #[serde(rename = "bot")]
    pub bots: Vec<BotConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BotConfig {
    pub id: u8,
    pub name: String,
}

fn default_idle() -> u64 {
    60
}
fn default_max_drive() -> u64 {
    600
}
fn default_code_ttl() -> u64 {
    600
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let cfg: Config = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        if self.bots.is_empty() || self.bots.len() > 16 {
            bail!("configure 1 to 16 [[bot]]s");
        }
        let mut seen = HashSet::new();
        for b in &self.bots {
            if b.id == 0 || !seen.insert(b.id) {
                bail!("bot ids must be unique and start at 1");
            }
            if b.name.is_empty() || b.name.len() > 32 {
                bail!("bot {}: a name of 1-32 characters", b.id);
            }
        }
        if self.listen.port() == self.operator_listen.port() && self.listen.ip() == self.operator_listen.ip() {
            bail!("the operator page needs its own listener");
        }
        if self.operator_listen.ip() == self.listen.ip() {
            bail!("operator_listen must not be on the phones' network (use the Ethernet address or 127.0.0.1)");
        }
        if !self.operator_password_hash.starts_with("$argon2") {
            bail!("operator_password_hash: make one with `omnibot-web hash-password`");
        }
        if self.idle_timeout_s < 10 || self.code_ttl_s < 30 {
            bail!("idle_timeout_s must be at least 10 and code_ttl_s at least 30");
        }
        Ok(())
    }

    pub fn limits(&self) -> Limits {
        Limits {
            idle: Duration::from_secs(self.idle_timeout_s),
            max_drive: Duration::from_secs(self.max_drive_s),
            code_ttl: Duration::from_secs(self.code_ttl_s),
            ..Limits::default()
        }
    }
}
