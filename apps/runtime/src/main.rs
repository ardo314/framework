//! Authoritative world state and its bounded public network runtime.
//!
//! Schemas are installed from validated compiler objects. Versioned checkpoints
//! preserve persistent world state; immutable blob bytes use a separate content
//! store. Plugin implementation and world scheduling remain outside this crate.

mod blobs;
mod checkpoints;
pub(crate) use checkpoints::CheckpointStore;
mod error;
mod identity;
#[cfg(test)]
mod packages;
#[cfg(test)]
pub(crate) use packages::PreparedWorld;
#[cfg(test)]
pub(crate) use packages::{WorldExport, WorldPackageError, WorldPackageLimits};
mod registry;
mod validate;
mod value;
mod world;

pub(crate) use blobs::{BlobError, BlobLimits, BlobStore};
pub(crate) use error::{Error, ValueError, ValueErrorKind};
pub(crate) use identity::{
    BehaviourRef, BlobRef, ComponentType, EntityHandle, EntityId, ExecutableType,
    ExecutionConnection, RelationshipType, ServiceRef, SystemRef, WorldId,
};
pub(crate) use value::Value;
#[cfg(test)]
pub(crate) use world::{ComponentMutation, EncodingError, QueryResult};
pub(crate) use world::{
    ComponentRevision, EncodingLimits, EntityFilter, ExecutionDirective, ExecutionPermit,
    InstanceStatus, PluginLifecycleStatus, Presence, Query, QueryDirection, QueryLimits,
    RelationshipMatch, RelationshipStep, StreamValue, World, WorldLimits, WorldState, WorldStore,
};
pub(crate) use world::{PersistenceError, SnapshotLimits};

/// Internal network host; SDKs implement the wire contract independently.
mod network;

#[cfg(test)]
mod tests;

mod application;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match application::main(std::env::args_os().skip(1).collect()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            application::event(
                "runtime_error",
                serde_json::json!({"message":error.to_string()}),
            );
            std::process::ExitCode::FAILURE
        }
    }
}
