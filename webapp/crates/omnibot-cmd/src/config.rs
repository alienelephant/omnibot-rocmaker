//! /etc/omnibot/cmd.toml (see cmd.example.toml).

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// UDP address the bots send to (the Pi's AP address, port 3335).
    pub udp_bind: SocketAddr,
    /// The Unix socket omnibot-web connects to.
    pub socket: PathBuf,
    /// The only uid allowed to connect to it (the botweb user).
    pub web_uid: u32,
    /// Peer records and the gateway counter (keys: mode 0600, botcmd only).
    pub state_file: PathBuf,
    #[serde(default = "default_net")]
    pub net: u8,
    #[serde(default = "default_gateway_addr")]
    pub gateway_addr: u16,
    #[serde(default = "default_lifetime")]
    pub session_lifetime_s: u32,
    #[serde(default = "default_heartbeat")]
    pub heartbeat_s: u16,
    #[serde(rename = "bot")]
    pub bots: Vec<BotConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BotConfig {
    /// The bot number, which is also its roclink node address (1, 2, 3...).
    pub id: u8,
    /// Its provisioned chain key, 32 hex digits, in a file only botcmd can read.
    pub key_file: PathBuf,
}

fn default_net() -> u8 {
    0x4F
}
fn default_gateway_addr() -> u16 {
    0xFF01
}
fn default_lifetime() -> u32 {
    86_400
}
fn default_heartbeat() -> u16 {
    10
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let cfg: Config = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        if self.bots.is_empty() {
            bail!("no [[bot]] configured");
        }
        if self.bots.len() > 16 {
            bail!("at most 16 bots");
        }
        let mut seen = HashSet::new();
        for b in &self.bots {
            if b.id == 0 {
                bail!("bot ids start at 1");
            }
            if !seen.insert(b.id) {
                bail!("bot {} configured twice", b.id);
            }
        }
        if !(0xFF00..=0xFFFE).contains(&self.gateway_addr) {
            bail!("gateway_addr must be a roclink gateway address (FF00-FFFE)");
        }
        if self.session_lifetime_s < 60 || self.heartbeat_s == 0 {
            bail!("session_lifetime_s must be at least 60 and heartbeat_s at least 1");
        }
        Ok(())
    }
}

impl BotConfig {
    /// The bot's chain key. Refuses a key file that others can read.
    pub fn key(&self) -> Result<[u8; 16]> {
        let meta = std::fs::metadata(&self.key_file).with_context(|| format!("{}", self.key_file.display()))?;
        if meta.permissions().mode() & 0o077 != 0 {
            bail!("{} is readable by others: chmod 600 it", self.key_file.display());
        }
        let text = std::fs::read_to_string(&self.key_file)?;
        parse_key(text.trim()).with_context(|| format!("{}", self.key_file.display()))
    }
}

/// 32 hex digits, optionally with spaces or commas and 0x prefixes (as provision.py prints them).
pub fn parse_key(s: &str) -> Result<[u8; 16]> {
    let hex: String = s
        .replace("0x", "")
        .replace("0X", "")
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    if hex.len() != 32 {
        bail!("a chain key is 32 hex digits");
    }
    let mut key = [0u8; 16];
    for (i, k) in key.iter_mut().enumerate() {
        *k = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)?;
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_in_provision_py_formats() {
        let k = parse_key("D158B5F4B078CE56DAFB6F3D64B00EDF").unwrap();
        assert_eq!(k[0], 0xD1);
        assert_eq!(parse_key("0xD1, 0x58, 0xB5, 0xF4, 0xB0, 0x78, 0xCE, 0x56, 0xDA, 0xFB, 0x6F, 0x3D, 0x64, 0xB0, 0x0E, 0xDF").unwrap(), k);
        assert!(parse_key("D158").is_err());
    }

    #[test]
    fn validation() {
        let base = r#"
            udp_bind = "10.42.1.1:3335"
            socket = "/run/omnibot/cmd.sock"
            web_uid = 990
            state_file = "/var/lib/omnibot/cmd.state"
        "#;
        let ok: Config = toml::from_str(&format!("{base}\n[[bot]]\nid = 1\nkey_file = \"/k1\"\n")).unwrap();
        assert!(ok.validate().is_ok());
        assert_eq!(ok.net, 0x4F);
        let dup: Config =
            toml::from_str(&format!("{base}\n[[bot]]\nid = 1\nkey_file = \"/a\"\n[[bot]]\nid = 1\nkey_file = \"/b\"\n")).unwrap();
        assert!(dup.validate().is_err());
        let none: Config = toml::from_str(&format!("{base}\nbot = []\n")).unwrap();
        assert!(none.validate().is_err());
        assert!(toml::from_str::<Config>(&format!("{base}\nsurprise = 1\nbot = []\n")).is_err());
    }
}
