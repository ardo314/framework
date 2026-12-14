use super::{ComponentType, EntityHandle, ExecutableType, RelationshipType};
/// A structural presence test; it never examines application field values.
#[derive(Debug, Clone)]
pub enum Presence {
    /// Presence of one exact concrete component type.
    Component(ComponentType),
    /// Presence of one exact concrete behaviour attachment, even if unavailable.
    Behaviour(ExecutableType),
    /// Presence of any attached behaviour implementing this exact interface ID.
    Interface(String),
}

/// Conjoined structural restrictions. Empty all/any/none lists impose no restriction.
#[derive(Debug, Clone, Default)]
pub struct EntityFilter {
    /// Every predicate must match.
    pub all: Vec<Presence>,
    /// When nonempty, at least one predicate must match.
    pub any: Vec<Presence>,
    /// No predicate may match.
    pub none: Vec<Presence>,
    /// Optional world-bound identity restriction; Some(empty) matches nothing.
    /// Deleted local identities are simply absent from the result.
    pub entities: Option<Vec<EntityHandle>>,
}

/// A local structural query with ordered, optional component projection columns.
#[derive(Debug, Clone, Default)]
pub struct Query {
    /// Restrictions on each returned entity.
    pub filter: EntityFilter,
    /// Exact component columns in caller order. Missing components become None;
    /// projecting a column does not implicitly require that component's presence.
    pub project: Vec<ComponentType>,
    /// Every path must reach at least one endpoint matching its target filter.
    /// Each condition is independent; roots appear once, regardless of path count.
    pub related: Vec<RelationshipMatch>,
}

/// Direction of one typed relationship step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryDirection {
    /// Follow edges from their source to their target.
    Outgoing,
    /// Follow edges from their target to their source.
    Incoming,
}

/// One explicit step in a finite relationship path.
#[derive(Debug, Clone)]
pub struct RelationshipStep {
    /// Exact world-bound relationship type.
    pub relationship: RelationshipType,
    /// Direction to follow at this step.
    pub direction: QueryDirection,
}

/// An existential path constraint on a query's root entity.
#[derive(Debug, Clone)]
pub struct RelationshipMatch {
    /// Nonempty explicit sequence. Matching takes exactly this many hops.
    pub path: Vec<RelationshipStep>,
    /// Structural restrictions on at least one final endpoint.
    pub target: EntityFilter,
}

/// One entity and its projection tuple. V is a borrowed or owned component value.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryRow<V> {
    /// Root entity identity; an entity appears at most once in a result.
    pub entity: EntityHandle,
    /// Values in projection order, with None for missing components.
    pub components: Vec<Option<V>>,
}
