//! Authoritative world state and its bounded public network runtime.
//!
//! Schemas are installed from validated compiler objects. Versioned checkpoints
//! preserve persistent world state; immutable blob bytes use a separate content
//! store. Plugin implementation and world scheduling remain outside this crate.

#![doc = include_str!("../../../docs/world-store.md")]

mod blobs;
mod checkpoints;
pub use checkpoints::CheckpointStore;
mod error;
mod identity;
mod packages;
pub use packages::{PreparedWorld, WorldExport, WorldPackageError, WorldPackageLimits};
mod registry;
mod validate;
mod value;
mod world;

pub use blobs::{BlobError, BlobLimits, BlobStore, BlobUpload};
pub use error::{Error, ValueError, ValueErrorKind};
pub use identity::{
    BehaviourRef, BlobRef, ComponentType, EntityHandle, EntityId, ExecutableType,
    ExecutionConnection, RelationshipType, ServiceRef, SystemRef, WorldId,
};
pub use value::Value;
pub use world::{
    CallValue, CallValueCodec, ComponentBatchError, ComponentMutation, ComponentRead,
    ComponentRevision, EncodingError, EncodingLimits, EntityFilter, ExecutionDirective,
    ExecutionPermit, InstanceStatus, LifecycleRequest, PluginLifecycleStatus, Presence, Query,
    QueryDirection, QueryLimits, QueryPage, QueryResult, QueryRow, Relationship, RelationshipMatch,
    RelationshipStep, StreamValue, ValueCodec, World, WorldLimits, WorldState, WorldStore,
};
pub use world::{PersistenceError, SnapshotLimits};

/// Public network host implementation; SDKs implement the wire contract independently.
pub mod network;
