use crate::{EntityId, ExecutionConnection, WorldId};
use framework_schema::DeclarationKind;

/// Framework failures from local world operations, not application domain results.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("world must be inactive with no execution connections before retirement: {0}")]
    #[cfg(test)]
    WorldInUse(WorldId),
    /// Pause requires a running or already paused world.
    #[error("invalid world lifecycle transition from {from:?} to {to:?}")]
    InvalidLifecycleTransition {
        from: crate::WorldState,
        to: crate::WorldState,
    },
    /// A plugin report refers to an earlier lifecycle request.
    #[error("stale lifecycle request")]
    StaleLifecycleRequest,
    /// A world that is not running rejects admission of new work.
    #[error("world execution is disabled: {0:?}")]
    WorldExecutionDisabled(crate::WorldState),
    /// This plugin has not acknowledged readiness for the current start request.
    #[error("plugin is not ready for execution: {0:?}")]
    PluginNotReady(ExecutionConnection),
    /// Plugin failure messages are bounded before storage.
    #[error("lifecycle failure message exceeds {limit} bytes")]
    LifecycleFailureTooLong { limit: usize },
    /// Component revision counters never wrap or reuse a token.
    #[error("component revision space exhausted")]
    RevisionExhausted,
    /// A conditional mutation used a token that does not match the current slot.
    #[error("component revision conflict")]
    ComponentRevisionConflict,
    /// An execution-local counter cannot allocate another unique identity.
    #[error("{scope} identifier space exhausted")]
    IdentifierExhausted { scope: &'static str },
    /// The requested world is absent from this store.
    #[error("world not found: {0}")]
    WorldNotFound(WorldId),
    /// A world-bound handle belongs to a different world or store.
    #[error("world mismatch: expected {expected}, found {actual}")]
    WorldMismatch { expected: WorldId, actual: WorldId },
    /// The local entity identity is absent in this world.
    #[error("entity {entity} not found in {world}")]
    EntityNotFound { world: WorldId, entity: EntityId },
    #[error("entity key must contain 1..256 UTF-8 bytes and no control characters")]
    InvalidEntityKey,
    #[error("entity key conflicts with an existing entity binding")]
    EntityKeyConflict,
    /// No declaration with this exact identity is installed in this world.
    #[error("schema type not installed: {0}")]
    TypeNotFound(String),
    /// Only concrete behaviour, service and system schemas may register execution.
    #[error("schema `{type_id}` is not executable: {actual:?}")]
    NotExecutable {
        type_id: String,
        actual: DeclarationKind,
    },
    /// This registration owner has disconnected or never existed in this world.
    #[error("execution connection not found: {0:?}")]
    ExecutionConnectionNotFound(ExecutionConnection),
    /// A concrete type already has a live registration; scaling is deferred.
    #[error("implementation already registered for `{0}`")]
    ImplementationAlreadyRegistered(String),
    /// A declaration cannot be removed while its concrete type has an implementation.
    #[error("declaration `{0}` is referenced by a live implementation")]
    DeclarationInUse(String),
    /// A connection cannot unregister another connection's implementation.
    #[error("implementation for `{type_id}` belongs to another connection")]
    ImplementationNotOwned { type_id: String },
    /// A concrete executable address has no persistent instance in this world.
    #[error("executable instance not declared: `{0}`")]
    InstanceNotDeclared(String),
    /// The addressed instance exists, but no implementation is registered for it.
    #[error("implementation unavailable for `{0}`")]
    ImplementationUnavailable(String),
    /// A local query exceeded a configurable resource guard.
    #[error("query {resource} exceeds configured limit {limit}")]
    QueryLimitExceeded {
        resource: &'static str,
        limit: usize,
    },
    /// Relationship queries require at least one explicitly directed step.
    #[error("relationship query path must contain at least one step")]
    EmptyQueryPath,
    /// Pagination must make progress rather than return endless empty pages.
    #[error("query page size must be greater than zero")]
    #[cfg(test)]
    InvalidQueryPageSize,
    /// An installed declaration is of the wrong world-model kind.
    #[error("wrong schema kind for `{type_id}`: expected {expected:?}, found {actual:?}")]
    WrongTypeKind {
        type_id: String,
        expected: DeclarationKind,
        actual: DeclarationKind,
    },
    /// A package identity is already installed with a different definition.
    #[error("conflicting installed schema `{package}`: {installed} versus {incoming}")]
    SchemaConflict {
        package: String,
        installed: String,
        incoming: String,
    },
    /// A candidate replacement failed validation and was not committed.
    #[error("invalid component `{type_id}`: {error}")]
    InvalidValue {
        type_id: String,
        #[source]
        error: ValueError,
    },
}

/// A structured component validation failure with a path to the offending value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{path}: {kind}")]
pub struct ValueError {
    /// Root `$`, named fields `["name"]`, sequence indices and payload steps.
    pub path: String,
    /// Machine-readable reason for rejection.
    pub kind: ValueErrorKind,
}

/// Validation reasons, kept separate from transport and application errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValueErrorKind {
    /// The dynamic representation does not match the expected schema kind.
    #[error("expected {expected}, found {actual}")]
    TypeMismatch {
        expected: String,
        actual: &'static str,
    },
    /// A required record field is absent.
    #[error("missing field `{0}`")]
    MissingField(String),
    /// A record contains an undeclared field.
    #[error("unknown field `{0}`")]
    UnknownField(String),
    /// Nominally different values are not structurally interchangeable.
    #[error("expected nominal type `{expected}`, found `{actual}`")]
    NominalMismatch { expected: String, actual: String },
    /// An enum, flag or variant case is undeclared.
    #[error("unknown case or flag `{0}`")]
    UnknownCase(String),
    /// A tuple must match the schema's exact arity.
    #[error("expected tuple length {expected}, found {actual}")]
    TupleLength { expected: usize, actual: usize },
    /// Unit and payload-bearing cases/results remain distinct.
    #[error("payload presence mismatch: expected payload={expected}, found payload={actual}")]
    PayloadPresence { expected: bool, actual: bool },
    /// A nested reference crosses the containing world's boundary.
    #[error("cross-world reference: expected {expected}, found {actual}")]
    CrossWorldReference { expected: WorldId, actual: WorldId },
    /// A concrete callable does not implement the expected exact contract.
    #[error("reference target `{concrete}` does not implement `{expected}`")]
    ReferenceContract { expected: String, concrete: String },
    /// Stored values cannot contain live stream resources.
    #[error("streams cannot be stored in components")]
    StreamInState,
    /// A configurable validation resource guard was reached.
    #[error("value nesting exceeds configured limit {limit}")]
    DepthLimit { limit: usize },
    /// A trusted schema metadata invariant was unexpectedly unavailable.
    #[error("named schema definition not found: `{0}`")]
    MissingDefinition(String),
}
