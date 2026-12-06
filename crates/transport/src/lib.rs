//! Bounded authenticated WebSocket world operations, independent of application execution.

#![doc = include_str!("../../../docs/protocol.md")]

mod config;
mod operations;
pub mod protocol;
mod server;
mod state;

pub use config::{Capability, ConfigError, CredentialGrant, ParticipantKind, ServerConfig};
pub use server::Server;
