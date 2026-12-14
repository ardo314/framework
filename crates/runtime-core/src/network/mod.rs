//! Bounded authenticated WebSocket world operations and owner-bound duplex invocation.

#![doc = include_str!("../../../../docs/protocol.md")]

mod blobs;
mod bulk;
mod config;
mod contracts;
mod events;
mod method_schema;
mod operations;
mod persistence;
pub use persistence::{PersistenceStatus, PersistenceTask};
mod peer;
pub mod protocol;
mod routing;
mod server;
mod state;
mod streams;
mod subscriptions;
mod task;

pub use config::{Capability, ConfigError, CredentialGrant, ParticipantKind, ServerConfig};
pub use events::EventSource;
pub use method_schema::MethodSchema;
pub use peer::{
    Cancellation, IncomingCall, Peer, PeerConfig, PeerError, PeerEvent, RequestHandle, StreamError,
    StreamReceiver, StreamScope, StreamSender,
};
pub use routing::Invocation;
pub use server::Server;
