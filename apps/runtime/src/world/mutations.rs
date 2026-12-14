#![doc = include_str!("../../../../docs/mutations.md")]

use super::World;
use crate::{ComponentType, EntityHandle, EntityId, Error, Value};
use std::{collections::BTreeMap, sync::Arc};

/// Opaque execution-local observation of one component slot, including absence.
/// Tokens belong to one entity and exact component type and have no wire format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentRevision {
    entity: EntityHandle,
    component: Arc<str>,
    sequence: u64,
    present: bool,
}

/// A component value and its revision observed under the same immutable borrow.
#[derive(Debug)]
pub struct ComponentRead<'a> {
    /// Current borrowed value; None means the component is absent.
    pub value: Option<&'a Value>,
    /// Token to supply to a later conditional mutation.
    pub revision: ComponentRevision,
}

#[derive(Debug, Default)]
struct EntityRevisions {
    last_change: u64,
    live: BTreeMap<Arc<str>, u64>,
}

/// No change log or component tombstones: one counter per touched live entity
/// and one entry per live component. Deleted entities release all their metadata.
#[derive(Debug, Default)]
pub(super) struct ComponentRevisions {
    last_change: u64,
    entities: BTreeMap<EntityId, EntityRevisions>,
}

impl ComponentRevisions {
    pub(super) fn remove_entity(&mut self, entity: EntityId) {
        self.entities.remove(&entity);
    }

    pub(super) fn advance(
        &mut self,
        entity: EntityId,
        component: &Arc<str>,
        present: bool,
    ) -> Result<(), Error> {
        let next = self
            .last_change
            .checked_add(1)
            .ok_or(Error::RevisionExhausted)?;
        let revisions = self.entities.entry(entity).or_default();
        revisions.last_change = next;
        if present {
            revisions.live.insert(component.clone(), next);
        } else {
            revisions.live.remove(component);
        }
        self.last_change = next;
        Ok(())
    }

    fn token(&self, entity: EntityHandle, component: &ComponentType) -> ComponentRevision {
        let revisions = self.entities.get(&entity.id);
        let live = revisions.and_then(|revisions| revisions.live.get(&component.id));
        ComponentRevision {
            entity,
            component: component.id.clone(),
            sequence: live
                .copied()
                .unwrap_or_else(|| revisions.map_or(0, |r| r.last_change)),
            present: live.is_some(),
        }
    }
}

/// One operation in an ordered component-only mutation batch.
#[derive(Debug)]
#[cfg(test)]
pub enum ComponentMutation {
    /// Validate and replace a whole component. None is an unconditional write.
    Set {
        entity: EntityHandle,
        component: ComponentType,
        value: Value,
        expected: Option<ComponentRevision>,
    },
    /// Remove a component. None is unconditional; absent removal is a no-op.
    Remove {
        entity: EntityHandle,
        component: ComponentType,
        expected: Option<ComponentRevision>,
    },
}

/// A batch stopped at the first failing operation. Earlier successes remain applied.
#[derive(Debug, thiserror::Error)]
#[error("component batch failed at operation {failed_index}: {error}")]
#[cfg(test)]
pub struct ComponentBatchError {
    /// Zero-based index of the failed operation; later operations were not attempted.
    pub failed_index: usize,
    /// Previous values returned by each successful operation, in input order.
    pub completed: Vec<Option<Value>>,
    /// The failing operation's typed error.
    #[source]
    pub error: Error,
}

impl World {
    /// Reads a value and revision together. Present tokens survive unrelated writes.
    /// Absent tokens are conservatively invalidated by any component change on
    /// this entity, allowing safe create-if-absent without retaining tombstones.
    ///
    /// # Errors
    /// Rejects invalid/foreign entities and component handles.
    pub fn component_with_revision(
        &self,
        entity: EntityHandle,
        component: &ComponentType,
    ) -> Result<ComponentRead<'_>, Error> {
        let value = self.component(entity, component)?;
        Ok(ComponentRead {
            value,
            revision: self.component_revisions.token(entity, component),
        })
    }

    /// Replaces a component only if its revision still matches the observation.
    /// Successful writes advance the token even when the value is unchanged.
    ///
    /// # Errors
    /// Returns ComponentRevisionConflict for stale or differently scoped tokens;
    /// handle, value and revision-exhaustion errors also leave state unchanged.
    pub fn compare_set_component(
        &mut self,
        entity: EntityHandle,
        component: &ComponentType,
        expected: &ComponentRevision,
        value: Value,
    ) -> Result<Option<Value>, Error> {
        self.check_revision(entity, component, expected)?;
        self.set_component(entity, component, value)
    }

    /// Removes a component only if its revision matches. Removing an already
    /// absent component with a current absence token succeeds without advancing it.
    ///
    /// # Errors
    /// Returns handle errors, revision conflict or revision exhaustion before mutation.
    pub fn compare_remove_component(
        &mut self,
        entity: EntityHandle,
        component: &ComponentType,
        expected: &ComponentRevision,
    ) -> Result<Option<Value>, Error> {
        self.check_revision(entity, component, expected)?;
        self.remove_component(entity, component)
    }

    /// Applies component operations in order under one exclusive world borrow.
    /// Readers cannot observe intermediate states during this call. On error,
    /// earlier successes remain and later operations are discarded, without rollback.
    /// This is a local component batch, not a general transaction API.
    ///
    /// # Errors
    /// Returns the first failure with its index and earlier operations' results.
    #[cfg(test)]
    pub fn apply_component_batch(
        &mut self,
        mutations: Vec<ComponentMutation>,
    ) -> Result<Vec<Option<Value>>, Box<ComponentBatchError>> {
        let mut completed = Vec::new();
        for mutation in mutations {
            let result = match mutation {
                ComponentMutation::Set {
                    entity,
                    component,
                    value,
                    expected,
                } => match expected {
                    Some(expected) => {
                        self.compare_set_component(entity, &component, &expected, value)
                    }
                    None => self.set_component(entity, &component, value),
                },
                ComponentMutation::Remove {
                    entity,
                    component,
                    expected,
                } => match expected {
                    Some(expected) => self.compare_remove_component(entity, &component, &expected),
                    None => self.remove_component(entity, &component),
                },
            };
            match result {
                Ok(previous) => completed.push(previous),
                Err(error) => {
                    return Err(Box::new(ComponentBatchError {
                        failed_index: completed.len(),
                        completed,
                        error,
                    }));
                }
            }
        }
        Ok(completed)
    }

    fn check_revision(
        &self,
        entity: EntityHandle,
        component: &ComponentType,
        expected: &ComponentRevision,
    ) -> Result<(), Error> {
        let current = self.component_with_revision(entity, component)?.revision;
        if current != *expected {
            return Err(Error::ComponentRevisionConflict);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorldStore;
    use framework_schema::{SchemaSource, compile_packages};

    fn setup(source: &str) -> (WorldStore, crate::WorldId) {
        let schemas = compile_packages(&[SchemaSource {
            name: "revisions.framework",
            text: source,
        }])
        .unwrap();
        let mut store = WorldStore::new().unwrap();
        let id = store.create_world().unwrap();
        store
            .world_mut(id)
            .unwrap()
            .install_packages(&schemas)
            .unwrap();
        (store, id)
    }

    #[test]
    fn revision_exhaustion_rejects_writes_and_removals_without_changing_tokens() {
        let (mut store, id) = setup("package test:revisions@1.0.0; component a; component b;");
        let world = store.world_mut(id).unwrap();
        let entity = world.create_entity().unwrap();
        let a = world.component_type("test:revisions@1.0.0/a").unwrap();
        let b = world.component_type("test:revisions@1.0.0/b").unwrap();
        let empty = || Value::Record(BTreeMap::new());
        world.component_revisions.last_change = u64::MAX - 1;
        world.set_component(entity, &a, empty()).unwrap();
        let token = world.component_with_revision(entity, &a).unwrap().revision;
        let absent = world.component_with_revision(entity, &b).unwrap().revision;
        assert!(matches!(
            world.compare_set_component(entity, &a, &token, empty()),
            Err(Error::RevisionExhausted)
        ));
        assert!(matches!(
            world.compare_remove_component(entity, &a, &token),
            Err(Error::RevisionExhausted)
        ));
        assert!(matches!(
            world.compare_set_component(entity, &b, &absent, empty()),
            Err(Error::RevisionExhausted)
        ));
        assert_eq!(
            world.compare_remove_component(entity, &b, &absent).unwrap(),
            None
        );
        assert_eq!(
            world.component_with_revision(entity, &a).unwrap().revision,
            token
        );
        assert_eq!(
            world.component_with_revision(entity, &b).unwrap().revision,
            absent
        );
        assert_eq!(world.component(entity, &a).unwrap(), Some(&empty()));
        assert_eq!(world.component(entity, &b).unwrap(), None);
        world.delete_entity(entity).unwrap();
        assert!(world.component_revisions.entities.is_empty());
    }

    #[test]
    fn component_churn_releases_removed_type_metadata_and_entity_deletion_releases_revisions() {
        let components = (0..64)
            .map(|i| format!("component c{i};"))
            .collect::<Vec<_>>()
            .join(" ");
        let (mut store, id) = setup(&format!("package test:revisions@1.0.0; {components}"));
        let world = store.world_mut(id).unwrap();
        let entity = world.create_entity().unwrap();
        for i in 0..64 {
            let component = world
                .component_type(&format!("test:revisions@1.0.0/c{i}"))
                .unwrap();
            world
                .set_component(entity, &component, Value::Record(BTreeMap::new()))
                .unwrap();
            world.remove_component(entity, &component).unwrap();
            assert!(
                world.component_revisions.entities[&entity.id]
                    .live
                    .is_empty()
            );
            assert_eq!(world.component_revisions.entities.len(), 1);
        }
        world.delete_entity(entity).unwrap();
        assert!(world.component_revisions.entities.is_empty());
    }
}
