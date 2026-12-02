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
    BehaviourRef, BlobRef, ComponentType, EntityHandle, EntityId, ServiceRef, WorldId,
};
pub use value::Value;
pub use world::{World, WorldLimits, WorldStore};
