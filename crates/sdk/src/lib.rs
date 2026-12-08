#![doc = include_str!("../../../docs/rust-sdk.md")]
mod client;
mod events;
pub use events::{EventSubscription, Notification, SubscriptionId};
pub mod values;
mod world;
pub use client::{CallContext, Client, Diagnostic, HandlerFuture, Registration};
pub use framework_runtime_core::{
    BehaviourRef, BlobRef, EncodingLimits, EntityFilter, EntityHandle, EntityId, Presence, Query,
    QueryDirection, QueryRow, RelationshipMatch, RelationshipStep, ServiceRef, Value, WorldState,
};
pub use framework_schema::{ValueType, rust_binding as binding};
pub use framework_transport::protocol;
pub use framework_transport::{
    Cancellation, Capability, PeerConfig, StreamReceiver, StreamScope, StreamSender,
};
pub use values::{Component, SdkHost, SdkValue, StreamId, TupleUnit};
pub use world::{
    CallOutput, Callable, ComponentRead, DynamicCall, LifecycleAction, LifecycleStatus,
    RemoteWorld, Revision, TypedCall,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Peer(#[from] framework_transport::PeerError),
    #[error("{code}: {message}")]
    Remote { code: String, message: String },
    #[error("invalid SDK protocol message")]
    Protocol,
    #[error("SDK session is closed")]
    Closed,
    #[error("handle belongs to another world/session")]
    Context,
    #[error("schema identity or fingerprint mismatch: {0}")]
    Schema(String),
    #[error("invalid SDK value")]
    Value,
    #[error("SDK capacity exceeded")]
    Limit,
    #[error("implementation already registered locally")]
    Registered,
    #[error("subscription ended: {0}")]
    SubscriptionEnded(String),
    #[error("unknown method: {0}")]
    Method(String),
    #[error(transparent)]
    Core(#[from] framework_runtime_core::Error),
    #[error(transparent)]
    Encoding(#[from] framework_runtime_core::EncodingError),
    #[error(transparent)]
    Compile(#[from] framework_schema::PackageError),
}
pub type Result<T> = std::result::Result<T, Error>;
