#![doc = include_str!("../../../../docs/queries.md")]

use super::World;
use crate::{
    ComponentType, EntityHandle, EntityId, Error, ExecutableType, RelationshipType, Value,
};
use framework_schema::DeclarationKind;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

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

/// Resource guards for local query work, separate from schema identity.
#[derive(Debug, Clone, Copy)]
pub struct QueryLimits {
    /// Maximum number of structural predicates and restricted entity addresses.
    pub max_predicates: usize,
    /// Maximum projection width.
    pub max_projection_columns: usize,
    /// Maximum returned rows; overflow is an error, never a partial success.
    pub max_results: usize,
    /// Maximum entity/predicate visits, including interface metadata preparation.
    pub max_work: usize,
    /// Maximum total path steps across all relationship conditions.
    pub max_path_steps: usize,
}

impl Default for QueryLimits {
    fn default() -> Self {
        Self {
            max_predicates: 1024,
            max_projection_columns: 128,
            max_results: 100_000,
            max_work: 1_000_000,
            max_path_steps: 32,
        }
    }
}

/// One entity and its projection tuple. V is a borrowed or owned component value.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryRow<V> {
    /// Root entity identity; an entity appears at most once in a result.
    pub entity: EntityHandle,
    /// Values in projection order, with None for missing components.
    pub components: Vec<Option<V>>,
}

/// A consistent local read borrowing component payloads without cloning them.
/// Its world borrow prevents mutation while rows remain in use.
#[derive(Debug)]
pub struct QueryResult<'a> {
    #[cfg(test)]
    columns: Vec<ComponentType>,
    rows: Vec<QueryRow<&'a Value>>,
}

/// A page view over an already materialized result, independent of query matching.
#[derive(Debug)]
#[cfg(test)]
pub struct QueryPage<'a, V> {
    rows: &'a [QueryRow<V>],
    next_offset: Option<usize>,
}

#[cfg(test)]
impl<'a, V> QueryPage<'a, V> {
    /// Borrows rows without copying projected values.
    #[cfg(test)]
    pub fn rows(&self) -> &'a [QueryRow<V>] {
        self.rows
    }
    /// Returns the next offset in this same result, or None at the end.
    /// Offsets are local result positions, not world/protocol cursors.
    #[cfg(test)]
    pub fn next_offset(&self) -> Option<usize> {
        self.next_offset
    }
}

impl<'a> QueryResult<'a> {
    /// Returns exact component columns in requested order, including duplicates.
    #[cfg(test)]
    pub fn columns(&self) -> &[ComponentType] {
        &self.columns
    }
    /// Returns rows ordered by ascending world-local entity identity.
    pub fn rows(&self) -> &[QueryRow<&'a Value>] {
        &self.rows
    }

    /// Reads a bounded page over this fixed local result. Out-of-range offsets
    /// return an empty terminal page. Membership and values remain stable under
    /// the world borrow; a fresh query is needed after world mutation.
    ///
    /// # Errors
    /// Rejects a zero page size, which would prevent forward progress.
    #[cfg(test)]
    pub fn page(&self, offset: usize, size: usize) -> Result<QueryPage<'_, &'a Value>, Error> {
        if size == 0 {
            return Err(Error::InvalidQueryPageSize);
        }
        let start = offset.min(self.rows.len());
        let end = start.saturating_add(size).min(self.rows.len());
        Ok(QueryPage {
            rows: &self.rows[start..end],
            next_offset: (end < self.rows.len()).then_some(end),
        })
    }
}

struct WorkBudget {
    remaining: usize,
    limit: usize,
}
impl WorkBudget {
    fn visit(&mut self) -> Result<(), Error> {
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or(Error::QueryLimitExceeded {
                resource: "work",
                limit: self.limit,
            })?;
        Ok(())
    }
}

enum PreparedPresence {
    Component(Arc<str>),
    Behaviours(BTreeSet<Arc<str>>),
}
struct PreparedFilter {
    all: Vec<PreparedPresence>,
    any: Vec<PreparedPresence>,
    none: Vec<PreparedPresence>,
    entities: Option<BTreeSet<EntityId>>,
}

struct PreparedPath {
    steps: Vec<(Arc<str>, QueryDirection)>,
    target: PreparedFilter,
}

impl World {
    /// Reads structural matches and all requested component columns in one pass.
    /// Presence of an unavailable behaviour still matches. No application values
    /// are decoded or copied to evaluate predicates.
    ///
    /// # Errors
    /// Rejects invalid/foreign schema handles and entity restrictions, and queries
    /// exceeding configured guards. Validation applies even to an empty world.
    #[cfg(test)]
    pub fn query(&self, query: &Query) -> Result<QueryResult<'_>, Error> {
        self.query_with_limits(query, QueryLimits::default())
    }

    /// Executes a query with explicit local resource limits.
    ///
    /// # Errors
    /// Returns the same validation errors as query; exceeding a limit returns no rows.
    pub fn query_with_limits(
        &self,
        query: &Query,
        limits: QueryLimits,
    ) -> Result<QueryResult<'_>, Error> {
        check_count(
            query.project.len(),
            limits.max_projection_columns,
            "projection columns",
        )?;
        for column in &query.project {
            self.check_type(column)?;
        }
        let mut budget = WorkBudget {
            remaining: limits.max_work,
            limit: limits.max_work,
        };
        let mut predicates = 0;
        let filter = self.prepare_filter(&query.filter, limits, &mut predicates, &mut budget)?;
        let paths = self.prepare_paths(&query.related, limits, &mut predicates, &mut budget)?;
        let mut rows = Vec::new();
        for (id, values) in &self.entities {
            budget.visit()?;
            if self.matches_filter(*id, values, &filter, &mut budget)?
                && self.matches_paths(*id, &paths, &mut budget)?
            {
                check_count(rows.len().saturating_add(1), limits.max_results, "results")?;
                rows.push(QueryRow {
                    entity: EntityHandle {
                        world: self.id,
                        id: *id,
                    },
                    components: query
                        .project
                        .iter()
                        .map(|column| values.get(&column.id))
                        .collect(),
                });
            }
        }
        Ok(QueryResult {
            #[cfg(test)]
            columns: query.project.clone(),
            rows,
        })
    }

    fn prepare_paths(
        &self,
        paths: &[RelationshipMatch],
        limits: QueryLimits,
        count: &mut usize,
        budget: &mut WorkBudget,
    ) -> Result<Vec<PreparedPath>, Error> {
        *count = count.saturating_add(paths.len());
        check_count(*count, limits.max_predicates, "predicates")?;
        let mut steps = 0usize;
        paths
            .iter()
            .map(|path| {
                if path.path.is_empty() {
                    return Err(Error::EmptyQueryPath);
                }
                steps = steps.saturating_add(path.path.len());
                check_count(steps, limits.max_path_steps, "path steps")?;
                let mut prepared = Vec::new();
                for step in &path.path {
                    budget.visit()?;
                    self.local(step.relationship.world)?;
                    let id = self
                        .schemas
                        .require_kind(step.relationship.id(), DeclarationKind::Relationship)?;
                    prepared.push((id, step.direction));
                }
                let target = self.prepare_filter(&path.target, limits, count, budget)?;
                Ok(PreparedPath {
                    steps: prepared,
                    target,
                })
            })
            .collect()
    }

    fn matches_paths(
        &self,
        root: EntityId,
        paths: &[PreparedPath],
        budget: &mut WorkBudget,
    ) -> Result<bool, Error> {
        for path in paths {
            let mut frontier = BTreeSet::from([root]);
            for (relationship, direction) in &path.steps {
                let mut next = BTreeSet::new();
                for entity in frontier {
                    budget.visit()?;
                    for neighbour in self.relationships.neighbours(
                        entity,
                        relationship.clone(),
                        *direction == QueryDirection::Incoming,
                    ) {
                        budget.visit()?;
                        next.insert(neighbour);
                    }
                }
                frontier = next;
                if frontier.is_empty() {
                    break;
                }
            }
            let mut found = false;
            for entity in frontier {
                budget.visit()?;
                if let Some(values) = self.entities.get(&entity) {
                    if self.matches_filter(entity, values, &path.target, budget)? {
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn prepare_filter(
        &self,
        filter: &EntityFilter,
        limits: QueryLimits,
        count: &mut usize,
        budget: &mut WorkBudget,
    ) -> Result<PreparedFilter, Error> {
        let mut prepare = |items: &[Presence]| -> Result<Vec<PreparedPresence>, Error> {
            *count = count.saturating_add(items.len());
            check_count(*count, limits.max_predicates, "predicates")?;
            items
                .iter()
                .map(|presence| {
                    budget.visit()?;
                    match presence {
                        Presence::Component(component) => {
                            self.check_type(component)?;
                            Ok(PreparedPresence::Component(component.id.clone()))
                        }
                        Presence::Behaviour(behaviour) => {
                            self.local(behaviour.world)?;
                            let id = self
                                .schemas
                                .require_kind(behaviour.id(), DeclarationKind::Behaviour)?;
                            Ok(PreparedPresence::Behaviours(BTreeSet::from([id])))
                        }
                        Presence::Interface(id) => {
                            self.schemas.require_kind(id, DeclarationKind::Interface)?;
                            let mut types = BTreeSet::new();
                            for declaration in self.schemas.declarations() {
                                budget.visit()?;
                                if declaration.kind == DeclarationKind::Behaviour
                                    && self.schemas.implements(&declaration.id, id)
                                {
                                    types.insert(self.schemas.require_kind(
                                        &declaration.id,
                                        DeclarationKind::Behaviour,
                                    )?);
                                }
                            }
                            Ok(PreparedPresence::Behaviours(types))
                        }
                    }
                })
                .collect()
        };
        let all = prepare(&filter.all)?;
        let any = prepare(&filter.any)?;
        let none = prepare(&filter.none)?;
        let entities = if let Some(entities) = &filter.entities {
            *count = count.saturating_add(entities.len());
            check_count(*count, limits.max_predicates, "predicates")?;
            for entity in entities {
                self.local(entity.world)?;
            }
            Some(entities.iter().map(|entity| entity.id).collect())
        } else {
            None
        };
        Ok(PreparedFilter {
            all,
            any,
            none,
            entities,
        })
    }

    fn matches_filter(
        &self,
        id: EntityId,
        values: &BTreeMap<Arc<str>, Value>,
        filter: &PreparedFilter,
        budget: &mut WorkBudget,
    ) -> Result<bool, Error> {
        if filter
            .entities
            .as_ref()
            .is_some_and(|entities| !entities.contains(&id))
        {
            return Ok(false);
        }
        let mut matches = |presence: &PreparedPresence| -> Result<bool, Error> {
            budget.visit()?;
            Ok(match presence {
                PreparedPresence::Component(component) => values.contains_key(component),
                PreparedPresence::Behaviours(types) => {
                    self.executables.has_any_behaviour(id, types)
                }
            })
        };
        for presence in &filter.all {
            if !matches(presence)? {
                return Ok(false);
            }
        }
        if !filter.any.is_empty() {
            let mut found = false;
            for presence in &filter.any {
                if matches(presence)? {
                    found = true;
                    break;
                }
            }
            if !found {
                return Ok(false);
            }
        }
        for presence in &filter.none {
            if matches(presence)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn check_count(count: usize, limit: usize, resource: &'static str) -> Result<(), Error> {
    if count > limit {
        return Err(Error::QueryLimitExceeded { resource, limit });
    }
    Ok(())
}
