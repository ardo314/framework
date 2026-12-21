pub(crate) mod browse;
mod encoding;
mod executables;
mod lifecycle;
mod mutations;
mod persistence;
pub use persistence::{PersistenceError, SnapshotLimits};
mod query;
mod relationships;

pub use encoding::{EncodingError, EncodingLimits, StreamValue};
use executables::Executables;
pub use executables::InstanceStatus;
use lifecycle::Lifecycle;
pub use lifecycle::{ExecutionDirective, ExecutionPermit, PluginLifecycleStatus, WorldState};
#[cfg(test)]
pub use mutations::ComponentMutation;
pub use mutations::ComponentRevision;
use mutations::ComponentRevisions;
#[cfg(test)]
pub use query::QueryResult;
pub use query::{
    EntityFilter, Presence, Query, QueryDirection, QueryLimits, RelationshipMatch, RelationshipStep,
};
use relationships::Relationships;

use crate::{
    BehaviourRef, BlobRef, ComponentType, EntityHandle, EntityId, Error, ServiceRef, Value,
    WorldId, registry::Registry, validate,
};
use framework_schema::{CanonicalDeclaration, CompiledPackage, CompiledPackages, DeclarationKind};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// Configurable local validation resource limits, not schema identity or encoding.
#[derive(Debug, Clone, Copy)]
pub struct WorldLimits {
    /// Maximum nested value depth, root zero; default 128.
    pub max_value_depth: usize,
}
impl Default for WorldLimits {
    fn default() -> Self {
        Self {
            max_value_depth: 128,
        }
    }
}

/// Local runtime state owner. Unique store identities prevent cross-store aliasing.
#[derive(Debug)]
pub struct WorldStore {
    id: u64,
    last_world: u64,
    limits: WorldLimits,
    worlds: BTreeMap<WorldId, World>,
}

impl WorldStore {
    /// Explicit host retirement. Export/import never invokes this automatically.
    /// Cooperative stop and execution disconnect must finish before removal.
    #[cfg(test)]
    pub fn retire_world(
        &mut self,
        id: WorldId,
        blobs: Option<&mut crate::BlobStore>,
    ) -> Result<(), crate::PersistenceError> {
        let world = self.world(id)?;
        if world.state() != WorldState::Inactive || world.executables.has_connections() {
            return Err(Error::WorldInUse(id).into());
        }
        if let Some(blobs) = blobs {
            blobs.forget_world(id);
        } else if !world.blob_keys()?.is_empty() {
            return Err(crate::BlobError::Unavailable.into());
        }
        self.worlds.remove(&id);
        Ok(())
    }
    /// Creates an empty store using default resource limits.
    ///
    /// # Errors
    /// Returns identifier exhaustion instead of reusing a store identity.
    pub fn new() -> Result<Self, Error> {
        Self::with_limits(WorldLimits::default())
    }

    /// Creates a store whose new worlds inherit these value-validation limits.
    ///
    /// # Errors
    /// Returns identifier exhaustion instead of reusing a store identity.
    pub fn with_limits(limits: WorldLimits) -> Result<Self, Error> {
        static LAST_STORE: AtomicU64 = AtomicU64::new(0);
        let mut previous = LAST_STORE.load(Ordering::Relaxed);
        let id = loop {
            let next = previous
                .checked_add(1)
                .ok_or(Error::IdentifierExhausted { scope: "store" })?;
            match LAST_STORE.compare_exchange_weak(
                previous,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break next,
                Err(current) => previous = current,
            }
        };
        Ok(Self {
            id,
            last_world: 0,
            limits,
            worlds: BTreeMap::new(),
        })
    }

    /// Creates an empty, editable world without executable functionality.
    ///
    /// # Errors
    /// Returns identifier exhaustion without changing existing worlds.
    pub fn create_world(&mut self) -> Result<WorldId, Error> {
        let local = self
            .last_world
            .checked_add(1)
            .ok_or(Error::IdentifierExhausted { scope: "world" })?;
        let id = WorldId {
            store: self.id,
            local,
        };
        self.worlds.insert(
            id,
            World {
                id,
                last_entity: 0,
                limits: self.limits,
                schemas: Registry::default(),
                entities: BTreeMap::new(),
                entity_keys: BTreeMap::new(),
                keys_by_entity: BTreeMap::new(),
                executables: Executables::default(),
                relationships: Relationships::default(),
                component_revisions: ComponentRevisions::default(),
                lifecycle: Lifecycle::default(),
            },
        );
        self.last_world = local;
        Ok(id)
    }
    /// Returns all current world identities.
    pub fn worlds(&self) -> impl Iterator<Item = WorldId> + '_ {
        self.worlds.keys().copied()
    }
    /// Borrows an existing world's state.
    ///
    /// # Errors
    /// Returns world-not-found, including for a world from another store.
    pub fn world(&self, id: WorldId) -> Result<&World, Error> {
        self.worlds.get(&id).ok_or(Error::WorldNotFound(id))
    }
    /// Exclusively borrows an existing world for local mutations.
    ///
    /// # Errors
    /// Returns world-not-found, including for a world from another store.
    pub fn world_mut(&mut self, id: WorldId) -> Result<&mut World, Error> {
        self.worlds.get_mut(&id).ok_or(Error::WorldNotFound(id))
    }
}

/// Authoritative state in one world. Entities have no intrinsic application fields.
#[derive(Debug)]
pub struct World {
    id: WorldId,
    last_entity: u64,
    limits: WorldLimits,
    schemas: Registry,
    entities: BTreeMap<EntityId, BTreeMap<Arc<str>, Value>>,
    entity_keys: BTreeMap<String, EntityId>,
    keys_by_entity: BTreeMap<EntityId, String>,
    executables: Executables,
    relationships: Relationships,
    component_revisions: ComponentRevisions,
    lifecycle: Lifecycle,
}

impl World {
    /// Returns this world's execution-local identity.
    pub fn id(&self) -> WorldId {
        self.id
    }
    /// Installs a complete validated package set independently of any execution.
    /// Reinstalling identical definitions is idempotent and preserves world data.
    ///
    /// # Errors
    /// Any conflicting exact identity rejects the entire incoming set before mutation.
    pub fn install_packages(&mut self, packages: &CompiledPackages) -> Result<(), Error> {
        self.schemas.install(packages)
    }
    /// Looks up exact installed package metadata.
    pub fn package(&self, id: &str) -> Option<&CompiledPackage> {
        self.schemas.package(id)
    }
    /// Lists installed packages without accessing another world's registry.
    pub fn packages(&self) -> impl Iterator<Item = &CompiledPackage> {
        self.schemas.packages()
    }
    /// Looks up installed declaration metadata, regardless of instance availability.
    pub fn declaration(&self, id: &str) -> Option<&CanonicalDeclaration> {
        self.schemas.declaration(id)
    }
    /// Lists installed declarations, without creating any world instances.
    #[cfg(test)]
    pub fn declarations(&self) -> impl Iterator<Item = &CanonicalDeclaration> {
        self.schemas.declarations()
    }
    /// Resolves an exact component identity into a world-bound type handle.
    ///
    /// # Errors
    /// Rejects uninstalled declarations and non-component kinds.
    pub fn component_type(&self, id: &str) -> Result<ComponentType, Error> {
        Ok(ComponentType {
            world: self.id,
            id: self.schemas.require_kind(id, DeclarationKind::Component)?,
        })
    }
    /// Creates an entity containing identity only, with no implicit components.
    ///
    /// # Errors
    /// Returns identifier exhaustion without changing existing entities.
    pub fn create_entity(&mut self) -> Result<EntityHandle, Error> {
        let next = self
            .last_entity
            .checked_add(1)
            .ok_or(Error::IdentifierExhausted { scope: "entity" })?;
        let id = EntityId(next);
        self.entities.insert(id, BTreeMap::new());
        self.last_entity = next;
        Ok(EntityHandle { world: self.id, id })
    }
    /// Atomically finds or creates a persistent entity by an exact world-local key.
    /// An explicit existing entity may be adopted only if neither identity is bound elsewhere.
    pub fn get_or_create_entity(
        &mut self,
        key: &str,
        existing: Option<EntityHandle>,
    ) -> Result<EntityHandle, Error> {
        if key.is_empty() || key.len() > 256 || key.chars().any(char::is_control) {
            return Err(Error::InvalidEntityKey);
        }
        if let Some(entity) = existing {
            self.entity_values(entity)?;
        }
        if let Some(id) = self.entity_keys.get(key) {
            if existing.is_some_and(|entity| entity.id != *id) {
                return Err(Error::EntityKeyConflict);
            }
            return self.entity(*id);
        }
        let entity = if let Some(entity) = existing {
            if self.keys_by_entity.contains_key(&entity.id) {
                return Err(Error::EntityKeyConflict);
            }
            entity
        } else {
            self.create_entity()?
        };
        self.entity_keys.insert(key.to_owned(), entity.id);
        self.keys_by_entity.insert(entity.id, key.to_owned());
        Ok(entity)
    }
    /// Lists world-bound entities; no generated application structs are required.
    pub fn entities(&self) -> impl Iterator<Item = EntityHandle> + '_ {
        self.entities.keys().map(|id| EntityHandle {
            world: self.id,
            id: *id,
        })
    }
    /// Explicitly binds a local entity ID to this world after checking existence.
    ///
    /// # Errors
    /// Returns entity-not-found for a local ID absent in this world.
    pub fn entity(&self, id: EntityId) -> Result<EntityHandle, Error> {
        let entity = EntityHandle { world: self.id, id };
        self.entity_values(entity)?;
        Ok(entity)
    }
    /// Constructs a world-bound local address without resolving target existence.
    /// This supports dangling references and structural query identity restrictions.
    pub fn entity_address(&self, id: EntityId) -> EntityHandle {
        EntityHandle { world: self.id, id }
    }
    /// Resolves a world-bound entity address without interpreting its component data.
    ///
    /// # Errors
    /// Rejects foreign addresses and entities that no longer exist.
    #[cfg(test)]
    pub fn resolve_entity(&self, address: EntityHandle) -> Result<EntityHandle, Error> {
        self.entity_values(address)?;
        Ok(address)
    }

    /// Deletes an entity, its components/attachments and all incident relationships.
    /// References stored on other entities remain unchanged and resolve as missing.
    /// All preconditions are checked before any mutation.
    ///
    /// # Errors
    /// Rejects foreign/missing entities and attached concrete types with live
    /// implementation registrations, leaving all state and relationships intact.
    pub fn delete_entity(&mut self, entity: EntityHandle) -> Result<(), Error> {
        self.entity_values(entity)?;
        self.executables.check_entity_removal(entity.id)?;
        self.executables.remove_entity(entity.id);
        self.relationships.remove_entity(entity.id);
        self.entities.remove(&entity.id);
        if let Some(key) = self.keys_by_entity.remove(&entity.id) {
            self.entity_keys.remove(&key);
        }
        self.component_revisions.remove_entity(entity.id);
        Ok(())
    }
    /// Borrows one current component value; absence is distinct from invalid handles.
    ///
    /// # Errors
    /// Rejects cross-world handles, missing entities and uninstalled component types.
    pub fn component(
        &self,
        entity: EntityHandle,
        component: &ComponentType,
    ) -> Result<Option<&Value>, Error> {
        let values = self.entity_values(entity)?;
        self.check_type(component)?;
        Ok(values.get(&component.id))
    }
    /// Lists the entity's attached component identities and immutable values.
    ///
    /// # Errors
    /// Rejects cross-world handles and missing entities.
    #[cfg(test)]
    pub fn components(
        &self,
        entity: EntityHandle,
    ) -> Result<impl Iterator<Item = (&str, &Value)>, Error> {
        Ok(self
            .entity_values(entity)?
            .iter()
            .map(|(id, value)| (id.as_ref(), value)))
    }
    /// Validates and replaces an entire component, returning its previous value.
    /// All validation completes before publishing any replacement.
    ///
    /// # Errors
    /// Rejects invalid handles/types/values without changing authoritative state.
    /// Returns revision exhaustion before publishing a replacement.
    pub fn set_component(
        &mut self,
        entity: EntityHandle,
        component: &ComponentType,
        value: Value,
    ) -> Result<Option<Value>, Error> {
        self.entity_values(entity)?;
        let declaration = self.check_type(component)?;
        validate::component(
            &self.schemas,
            self.id,
            &declaration.members,
            &value,
            self.limits,
        )
        .map_err(|error| Error::InvalidValue {
            type_id: component.id().into(),
            error,
        })?;
        self.component_revisions
            .advance(entity.id, &component.id, true)?;
        Ok(self
            .entities
            .get_mut(&entity.id)
            .expect("entity checked before mutation")
            .insert(component.id.clone(), value))
    }
    /// Removes only the named component, leaving the entity and other data intact.
    ///
    /// # Errors
    /// Rejects cross-world handles, missing entities and uninstalled component types.
    /// Returns revision exhaustion before removing a present component.
    pub fn remove_component(
        &mut self,
        entity: EntityHandle,
        component: &ComponentType,
    ) -> Result<Option<Value>, Error> {
        self.entity_values(entity)?;
        self.check_type(component)?;
        if self.entities[&entity.id].contains_key(&component.id) {
            self.component_revisions
                .advance(entity.id, &component.id, false)?;
        }
        Ok(self
            .entities
            .get_mut(&entity.id)
            .expect("entity checked before mutation")
            .remove(&component.id))
    }
    /// Constructs a concrete non-resolving behaviour address, not an attachment.
    ///
    /// # Errors
    /// Rejects foreign/missing entities and absent/wrong-kind concrete schema types.
    pub fn behaviour_reference(
        &self,
        entity: EntityHandle,
        concrete: &str,
    ) -> Result<BehaviourRef, Error> {
        self.entity_values(entity)?;
        self.behaviour_address(entity, concrete)
    }
    /// Constructs a typed address without requiring a currently present entity.
    /// It retains world context and exact concrete schema identity for remote clients.
    pub fn behaviour_address(
        &self,
        entity: EntityHandle,
        concrete: &str,
    ) -> Result<BehaviourRef, Error> {
        self.local(entity.world())?;
        Ok(BehaviourRef {
            entity,
            concrete: self
                .schemas
                .require_kind(concrete, DeclarationKind::Behaviour)?,
        })
    }
    /// Constructs a concrete non-resolving service address, not a singleton instance.
    ///
    /// # Errors
    /// Rejects absent or wrong-kind concrete schema types.
    pub fn service_reference(&self, concrete: &str) -> Result<ServiceRef, Error> {
        Ok(ServiceRef {
            world: self.id,
            concrete: self
                .schemas
                .require_kind(concrete, DeclarationKind::Service)?,
        })
    }
    /// Binds an opaque blob key to this world without creating or resolving content.
    pub fn blob_reference(&self, key: impl Into<Arc<[u8]>>) -> BlobRef {
        BlobRef {
            world: self.id,
            key: key.into(),
        }
    }

    fn local(&self, actual: WorldId) -> Result<(), Error> {
        if actual != self.id {
            return Err(Error::WorldMismatch {
                expected: self.id,
                actual,
            });
        }
        Ok(())
    }
    fn entity_values(&self, entity: EntityHandle) -> Result<&BTreeMap<Arc<str>, Value>, Error> {
        self.local(entity.world)?;
        self.entities.get(&entity.id).ok_or(Error::EntityNotFound {
            world: self.id,
            entity: entity.id,
        })
    }
    fn check_type(&self, component: &ComponentType) -> Result<&CanonicalDeclaration, Error> {
        self.local(component.world)?;
        self.schemas
            .declaration(component.id())
            .ok_or_else(|| Error::TypeNotFound(component.id().into()))
    }
}

impl World {
    pub(crate) fn blob_keys(
        &self,
    ) -> Result<std::collections::BTreeSet<[u8; 32]>, crate::BlobError> {
        let mut keys = std::collections::BTreeSet::new();
        let mut work: Vec<_> = self
            .entities
            .values()
            .flat_map(|components| components.values())
            .collect();
        while let Some(value) = work.pop() {
            match value {
                Value::Blob(reference) => {
                    keys.insert(
                        reference
                            .key()
                            .try_into()
                            .map_err(|_| crate::BlobError::Unavailable)?,
                    );
                }
                Value::Record(fields) => work.extend(fields.values()),
                Value::Tuple(values) | Value::List(values) => work.extend(values),
                Value::Named { value, .. } => work.push(value),
                Value::Option(Some(value))
                | Value::Variant {
                    payload: Some(value),
                    ..
                }
                | Value::Result(Ok(Some(value)) | Err(Some(value))) => work.push(value),
                _ => {}
            }
        }
        Ok(keys)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identifier_exhaustion_never_reuses_ids_or_changes_existing_state() {
        let mut store = WorldStore::new().unwrap();
        let id = store.create_world().unwrap();
        store.last_world = u64::MAX;
        assert!(matches!(
            store.create_world(),
            Err(Error::IdentifierExhausted { scope: "world" })
        ));
        assert_eq!(store.worlds().collect::<Vec<_>>(), [id]);
        let world = store.world_mut(id).unwrap();
        let entity = world.create_entity().unwrap();
        world.last_entity = u64::MAX;
        assert!(matches!(
            world.create_entity(),
            Err(Error::IdentifierExhausted { scope: "entity" })
        ));
        assert_eq!(world.entities().collect::<Vec<_>>(), [entity]);
    }
}
