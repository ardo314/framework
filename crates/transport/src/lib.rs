//! Bounded authenticated WebSocket world operations and owner-bound duplex invocation.

#![doc = include_str!("../../../docs/protocol.md")]

mod config;
mod contracts;
mod events;
mod operations;
mod peer;
pub mod protocol;
mod routing;
mod server;
mod state;
mod subscriptions;
mod task;

pub use config::{Capability, ConfigError, CredentialGrant, ParticipantKind, ServerConfig};
pub use events::EventSource;
pub use peer::{Cancellation, IncomingCall, Peer, PeerConfig, PeerError, PeerEvent, RequestHandle};
pub use routing::Invocation;
pub use server::Server;
