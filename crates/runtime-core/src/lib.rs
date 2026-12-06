//! Authoritative local world state, independent of transport and execution.
//!
//! Schemas are installed from validated compiler objects. This crate defines no
//! wire encoding, persistence format, plugin implementation or world scheduler.

#![doc = include_str!("../../../docs/world-store.md")]

mod error;
mod identity;
mod registry;
mod validate;
mod value;
mod world;

pub use error::{Error, ValueError, ValueErrorKind};
pub use identity::{
    BehaviourRef, BlobRef, ComponentType, EntityHandle, EntityId, ExecutableType,
    ExecutionConnection, RelationshipType, ServiceRef, SystemRef, WorldId,
};
pub use value::Value;
pub use world::{
    ComponentBatchError, ComponentMutation, ComponentRead, ComponentRevision, EntityFilter,
    ExecutionDirective, ExecutionPermit, InstanceStatus, LifecycleRequest, PluginLifecycleStatus,
    Presence, Query, QueryDirection, QueryLimits, QueryPage, QueryResult, QueryRow, Relationship,
    RelationshipMatch, RelationshipStep, World, WorldLimits, WorldState, WorldStore,
};
