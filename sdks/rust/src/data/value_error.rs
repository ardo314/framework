use super::WorldId;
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
