//! omnibot-cmd: the roclink gateway the bots join, and the only path to them
//! (docs/ARCHITECTURE.md sections 4-5).
//!
//! - [`core`]: every decision, without I/O (unit-tested against a simulated bot).
//! - [`server`]: the sockets around it.
//! - [`config`], [`state`]: the config file and the persisted peer records.

pub mod config;
pub mod core;
pub mod server;
pub mod state;
