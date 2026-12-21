#![doc = include_str!("../README.md")]
#[path = "binding.rs"]
mod binding_support;
mod data;
pub mod schema;
pub mod wire;
pub use binding_support::__framework as binding;
pub use data::{
    BehaviourRef, BlobRef, CallValueCodec, ComponentType, EncodingError, EncodingLimits,
    EntityFilter, EntityHandle, EntityId, ExecutableType, MetadataError, Presence, Query,
    QueryDirection, QueryRow, RelationshipMatch, RelationshipStep, RelationshipType, SchemaContext,
    ServiceRef, StreamValue, SystemRef, Value, ValueCodec, ValueError, ValueErrorKind, WorldId,
    WorldState,
};
pub(crate) use data::{World, WorldLimits};
pub use schema::{SchemaRow, SchemaSource, ValueType};
mod browse;
mod client;
pub use browse::{BrowseKey, BrowseKind, BrowsePage, BrowseRequest, BrowseRow, BrowseSubscription};
mod events;
mod plugin;
pub use events::{EventSubscription, Notification, SubscriptionId};
pub use plugin::{
    InstanceBinding, PluginBinding, PluginClient, PluginConfig, PluginEntity, PluginWorld,
    run_plugin, serve_plugin,
};
pub mod values;
mod world;
pub use client::{CallContext, Client, Diagnostic, HandlerFuture, Registration};
pub use values::{Component, SdkHost, SdkValue, StreamId, TupleUnit};
pub use wire::protocol;
pub use wire::{Cancellation, Capability, PeerConfig, StreamReceiver, StreamScope, StreamSender};
pub use world::{
    CallOutput, Callable, ComponentRead, DynamicCall, LifecycleAction, LifecycleStatus,
    RemoteWorld, Revision, TypedCall,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Peer(#[from] wire::PeerError),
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
    Metadata(#[from] MetadataError),
    #[error(transparent)]
    Encoding(#[from] EncodingError),
}
pub type Result<T> = std::result::Result<T, Error>;
