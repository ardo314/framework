//! Bounded authenticated NATS world operations and owner-bound duplex invocation.

#![doc = include_str!("../../../../docs/protocol.md")]

mod blobs;
mod browse;
mod bulk;
mod config;
mod contracts;
mod events;
mod method_schema;
pub(crate) mod nats;
mod operations;
mod persistence;
pub use persistence::{PersistenceStatus, PersistenceTask};
#[cfg(test)]
mod peer;
pub(crate) mod protocol;
mod routing;
mod server;
mod state;
mod streams;
mod subscriptions;
mod task;

pub use config::{Capability, ConfigError, CredentialGrant, ParticipantKind, ServerConfig};
pub use events::EventSource;
pub use method_schema::MethodSchema;
#[cfg(test)]
pub(crate) use peer::{IncomingCall, Peer, PeerConfig, PeerError, PeerEvent, StreamError};
#[cfg(test)]
pub use routing::Invocation;
pub use server::Server;
