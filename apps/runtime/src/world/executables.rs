use super::World;
use crate::{
    BehaviourRef, EntityHandle, EntityId, Error, ExecutableType, ExecutionConnection, ServiceRef,
    SystemRef,
};
use framework_schema::DeclarationKind;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Persistent declaration existence and transient execution availability are separate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceStatus {
    /// A valid address has no persistent instance in the world.
    Absent,
    /// The instance exists but its concrete type has no live registration.
    Unavailable,
    /// The instance exists and its concrete type has a live registration.
    /// This does not imply health, lifecycle readiness or invocation success.
    Available,
}

#[derive(Debug, Default)]
pub(super) struct Executables {
    pub(super) behaviours: BTreeMap<EntityId, BTreeSet<Arc<str>>>,
    pub(super) services: BTreeSet<Arc<str>>,
    pub(super) systems: BTreeSet<Arc<str>>,
    execution: ExecutionRegistry,
}

/// Transient ownership only; contains no persistent instances or application state.
#[derive(Debug, Default)]
struct ExecutionRegistry {
    last_connection: u64,
    connections: BTreeSet<ExecutionConnection>,
    implementations: BTreeMap<Arc<str>, ExecutionConnection>,
}

impl ExecutionRegistry {
    fn require_unregistered(&self, concrete: &str) -> Result<(), Error> {
        if self.implementations.contains_key(concrete) {
            return Err(Error::DeclarationInUse(concrete.into()));
        }
        Ok(())
    }
}

impl Executables {
    pub(super) fn availability(&self, concrete: &str) -> InstanceStatus {
        if self.execution.implementations.contains_key(concrete) {
            InstanceStatus::Available
        } else {
            InstanceStatus::Unavailable
        }
    }
    #[cfg(test)]
    pub(super) fn has_connections(&self) -> bool {
        !self.execution.connections.is_empty()
    }
    pub(super) fn has_any_behaviour(&self, entity: EntityId, types: &BTreeSet<Arc<str>>) -> bool {
        self.behaviours
            .get(&entity)
            .is_some_and(|attached| attached.iter().any(|id| types.contains(id)))
    }
    pub(super) fn check_entity_removal(&self, entity: EntityId) -> Result<(), Error> {
        for concrete in self.behaviours.get(&entity).into_iter().flatten() {
            self.execution.require_unregistered(concrete)?;
        }
        Ok(())
    }

    pub(super) fn remove_entity(&mut self, entity: EntityId) {
        self.behaviours.remove(&entity);
    }
}

impl World {
    /// Resolves an installed concrete executable type without declaring an instance.
    ///
    /// # Errors
    /// Rejects uninstalled types, interfaces, components and relationships.
    pub fn executable_type(&self, id: &str) -> Result<ExecutableType, Error> {
        let declaration = self
            .schemas
            .declaration(id)
            .ok_or_else(|| Error::TypeNotFound(id.into()))?;
        let kind = declaration.kind;
        if !matches!(
            kind,
            DeclarationKind::Behaviour | DeclarationKind::Service | DeclarationKind::System
        ) {
            return Err(Error::NotExecutable {
                type_id: id.into(),
                actual: kind,
            });
        }
        Ok(ExecutableType {
            world: self.id,
            id: self.schemas.require_kind(id, kind)?,
            kind,
        })
    }

    /// Explicitly declares a service singleton; repeated declarations are idempotent.
    /// No execution registration is created.
    ///
    /// # Errors
    /// Rejects absent or non-service schema types.
    pub fn declare_service(&mut self, concrete: &str) -> Result<ServiceRef, Error> {
        let address = self.service_reference(concrete)?;
        self.executables.services.insert(address.concrete.clone());
        Ok(address)
    }

    /// Lists persistent service singletons even when execution is unavailable.
    pub fn services(&self) -> impl Iterator<Item = ServiceRef> + '_ {
        self.executables.services.iter().map(|concrete| ServiceRef {
            world: self.id,
            concrete: concrete.clone(),
        })
    }

    /// Removes a service singleton after its implementation has been unregistered.
    /// Stored addresses remain intact and identify a later declaration of this type.
    /// Returns whether a declaration was removed.
    ///
    /// # Errors
    /// Rejects foreign addresses, absent/wrong-kind schema types and declarations
    /// still referenced by a live implementation. Rejection leaves state unchanged.
    pub fn remove_service(&mut self, address: &ServiceRef) -> Result<bool, Error> {
        self.local(address.world)?;
        self.schemas
            .require_kind(address.concrete_type(), DeclarationKind::Service)?;
        self.executables
            .execution
            .require_unregistered(address.concrete_type())?;
        Ok(self.executables.services.remove(&address.concrete))
    }

    /// Discovers all declared services implementing an exact inherited interface.
    /// No implementation is automatically selected.
    ///
    /// # Errors
    /// Rejects absent or non-interface contracts.
    #[cfg(test)]
    pub fn services_implementing(
        &self,
        interface: &str,
    ) -> Result<impl Iterator<Item = ServiceRef> + '_, Error> {
        let target = self
            .schemas
            .require_kind(interface, DeclarationKind::Interface)?;
        Ok(self
            .services()
            .filter(move |address| self.schemas.implements(address.concrete_type(), &target)))
    }

    /// Constructs a concrete system address without declaring or scheduling it.
    ///
    /// # Errors
    /// Rejects absent or non-system schema types.
    pub fn system_reference(&self, concrete: &str) -> Result<SystemRef, Error> {
        Ok(SystemRef {
            world: self.id,
            concrete: self
                .schemas
                .require_kind(concrete, DeclarationKind::System)?,
        })
    }

    /// Explicitly declares a system singleton; repeated declarations are idempotent.
    /// Scheduling remains the plugin's responsibility.
    ///
    /// # Errors
    /// Rejects absent or non-system schema types.
    pub fn declare_system(&mut self, concrete: &str) -> Result<SystemRef, Error> {
        let address = self.system_reference(concrete)?;
        self.executables.systems.insert(address.concrete.clone());
        Ok(address)
    }

    /// Lists persistent system singletons even when execution is unavailable.
    pub fn systems(&self) -> impl Iterator<Item = SystemRef> + '_ {
        self.executables.systems.iter().map(|concrete| SystemRef {
            world: self.id,
            concrete: concrete.clone(),
        })
    }

    /// Removes a system singleton after its implementation has been unregistered.
    /// Returns whether a declaration was removed; execution is not stopped implicitly.
    ///
    /// # Errors
    /// Rejects foreign addresses, absent/wrong-kind schema types and declarations
    /// still referenced by a live implementation. Rejection leaves state unchanged.
    pub fn remove_system(&mut self, address: &SystemRef) -> Result<bool, Error> {
        self.local(address.world)?;
        self.schemas
            .require_kind(address.concrete_type(), DeclarationKind::System)?;
        self.executables
            .execution
            .require_unregistered(address.concrete_type())?;
        Ok(self.executables.systems.remove(&address.concrete))
    }

    /// Returns attachment existence separately from concrete-type availability.
    ///
    /// # Errors
    /// Rejects foreign/missing entities and absent/wrong-kind schema types.
    pub fn behaviour_status(&self, address: &BehaviourRef) -> Result<InstanceStatus, Error> {
        self.entity_values(address.entity)?;
        self.schemas
            .require_kind(address.concrete_type(), DeclarationKind::Behaviour)?;
        let exists = self
            .executables
            .behaviours
            .get(&address.entity.id)
            .is_some_and(|types| types.contains(&address.concrete));
        Ok(self.instance_status(exists, address.concrete_type()))
    }

    /// Returns service declaration existence separately from execution availability.
    ///
    /// # Errors
    /// Rejects foreign addresses and absent/wrong-kind schema types.
    pub fn service_status(&self, address: &ServiceRef) -> Result<InstanceStatus, Error> {
        self.local(address.world)?;
        self.schemas
            .require_kind(address.concrete_type(), DeclarationKind::Service)?;
        Ok(self.instance_status(
            self.executables.services.contains(&address.concrete),
            address.concrete_type(),
        ))
    }

    /// Returns system declaration existence separately from execution availability.
    ///
    /// # Errors
    /// Rejects foreign addresses and absent/wrong-kind schema types.
    pub fn system_status(&self, address: &SystemRef) -> Result<InstanceStatus, Error> {
        self.local(address.world)?;
        self.schemas
            .require_kind(address.concrete_type(), DeclarationKind::System)?;
        Ok(self.instance_status(
            self.executables.systems.contains(&address.concrete),
            address.concrete_type(),
        ))
    }

    /// Resolves an existing behaviour attachment to its current registration owner.
    /// Reattaching the same concrete type makes an old address resolve again.
    /// This performs no invocation and selects no alternative implementation.
    ///
    /// # Errors
    /// Rejects invalid addresses, missing attachments and unavailable implementations.
    pub fn resolve_behaviour(&self, address: &BehaviourRef) -> Result<ExecutionConnection, Error> {
        self.resolve_registration(self.behaviour_status(address)?, address.concrete_type())
    }

    /// Resolves a declared service to its current registration owner.
    /// Re-declaring the same concrete type makes an old address resolve again.
    ///
    /// # Errors
    /// Rejects invalid addresses, missing declarations and unavailable implementations.
    pub fn resolve_service(&self, address: &ServiceRef) -> Result<ExecutionConnection, Error> {
        self.resolve_registration(self.service_status(address)?, address.concrete_type())
    }

    /// Opens a world-local ownership scope for transient registrations.
    /// The transport layer must explicitly disconnect this scope on connection loss.
    ///
    /// # Errors
    /// Returns identifier exhaustion without altering registrations or world state.
    pub fn connect_execution(&mut self) -> Result<ExecutionConnection, Error> {
        let execution = &mut self.executables.execution;
        let local = execution
            .last_connection
            .checked_add(1)
            .ok_or(Error::IdentifierExhausted {
                scope: "execution connection",
            })?;
        let connection = ExecutionConnection {
            world: self.id,
            local,
        };
        execution.connections.insert(connection);
        execution.last_connection = local;
        self.lifecycle.connect(connection);
        Ok(connection)
    }

    /// Registers one concrete type for this world, without creating any instances.
    /// Behaviours apply to existing and future attachments of the concrete type.
    /// Service/system singletons must have been explicitly declared first.
    ///
    /// # Errors
    /// Rejects foreign/stale connections or types, undeclared singletons, and any
    /// duplicate live registration (including from the same owner). Horizontal
    /// scaling is deferred; a duplicate never replaces the existing owner.
    pub fn register_implementation(
        &mut self,
        connection: ExecutionConnection,
        executable: &ExecutableType,
    ) -> Result<(), Error> {
        self.check_connection(connection)?;
        self.local(executable.world)?;
        self.schemas
            .require_kind(executable.id(), executable.kind)?;
        let declared = match executable.kind {
            DeclarationKind::Service => self.executables.services.contains(&executable.id),
            DeclarationKind::System => self.executables.systems.contains(&executable.id),
            _ => true,
        };
        if !declared {
            return Err(Error::InstanceNotDeclared(executable.id().into()));
        }
        use std::collections::btree_map::Entry;
        match self
            .executables
            .execution
            .implementations
            .entry(executable.id.clone())
        {
            Entry::Vacant(entry) => {
                entry.insert(connection);
                Ok(())
            }
            Entry::Occupied(_) => Err(Error::ImplementationAlreadyRegistered(
                executable.id().into(),
            )),
        }
    }

    /// Unregisters only this connection's implementation, preserving declarations.
    /// Returns false if the type is already unregistered. The connection stays open.
    ///
    /// # Errors
    /// Rejects foreign/stale connections or types and attempts to remove another
    /// connection's implementation. Rejection leaves ownership and state unchanged.
    pub fn unregister_implementation(
        &mut self,
        connection: ExecutionConnection,
        executable: &ExecutableType,
    ) -> Result<bool, Error> {
        self.check_connection(connection)?;
        self.local(executable.world)?;
        self.schemas
            .require_kind(executable.id(), executable.kind)?;
        use std::collections::btree_map::Entry;
        match self
            .executables
            .execution
            .implementations
            .entry(executable.id.clone())
        {
            Entry::Vacant(_) => Ok(false),
            Entry::Occupied(entry) => {
                if *entry.get() != connection {
                    return Err(Error::ImplementationNotOwned {
                        type_id: executable.id().into(),
                    });
                }
                entry.remove();
                Ok(true)
            }
        }
    }

    /// Inspects the current concrete-type registration independently of instances.
    ///
    /// # Errors
    /// Rejects types from another world or absent/wrong-kind schema types.
    pub fn implementation_owner(
        &self,
        executable: &ExecutableType,
    ) -> Result<Option<ExecutionConnection>, Error> {
        self.local(executable.world)?;
        self.schemas
            .require_kind(executable.id(), executable.kind)?;
        Ok(self
            .executables
            .execution
            .implementations
            .get(&executable.id)
            .copied())
    }

    /// Removes only this owner's registrations, preserving all persistent state.
    /// Repeating disconnect for an already closed local scope is harmless.
    ///
    /// # Errors
    /// Rejects a connection belonging to another world.
    pub fn disconnect_execution(&mut self, connection: ExecutionConnection) -> Result<(), Error> {
        self.local(connection.world)?;
        let execution = &mut self.executables.execution;
        execution.connections.remove(&connection);
        execution
            .implementations
            .retain(|_, owner| *owner != connection);
        self.lifecycle.disconnect(connection);
        Ok(())
    }

    pub(super) fn check_connection(&self, connection: ExecutionConnection) -> Result<(), Error> {
        self.local(connection.world)?;
        if !self.executables.execution.connections.contains(&connection) {
            return Err(Error::ExecutionConnectionNotFound(connection));
        }
        Ok(())
    }

    pub(super) fn resolve_registration(
        &self,
        status: InstanceStatus,
        concrete: &str,
    ) -> Result<ExecutionConnection, Error> {
        if status == InstanceStatus::Absent {
            return Err(Error::InstanceNotDeclared(concrete.into()));
        }
        self.executables
            .execution
            .implementations
            .get(concrete)
            .copied()
            .ok_or_else(|| Error::ImplementationUnavailable(concrete.into()))
    }

    fn instance_status(&self, exists: bool, concrete: &str) -> InstanceStatus {
        if !exists {
            InstanceStatus::Absent
        } else if self
            .executables
            .execution
            .implementations
            .contains_key(concrete)
        {
            InstanceStatus::Available
        } else {
            InstanceStatus::Unavailable
        }
    }

    /// Attaches one concrete behaviour without requiring execution or components.
    /// Repeating the operation returns the existing attachment's address.
    ///
    /// # Errors
    /// Rejects foreign/missing entities and absent/wrong-kind schema types.
    pub fn attach_behaviour(
        &mut self,
        entity: EntityHandle,
        concrete: &str,
    ) -> Result<BehaviourRef, Error> {
        let address = self.behaviour_reference(entity, concrete)?;
        self.executables
            .behaviours
            .entry(entity.id)
            .or_default()
            .insert(address.concrete.clone());
        Ok(address)
    }

    /// Removes an attachment after its concrete implementation is unregistered.
    /// Stored addresses remain intact and identify a later attachment of this type.
    /// Returns whether an attachment was removed.
    ///
    /// # Errors
    /// Rejects foreign/missing entities, absent/wrong-kind schema types and concrete
    /// types with live registrations. Rejection leaves the attachment unchanged.
    pub fn detach_behaviour(&mut self, address: &BehaviourRef) -> Result<bool, Error> {
        self.entity_values(address.entity)?;
        self.schemas
            .require_kind(address.concrete_type(), DeclarationKind::Behaviour)?;
        self.executables
            .execution
            .require_unregistered(address.concrete_type())?;
        let Some(types) = self.executables.behaviours.get_mut(&address.entity.id) else {
            return Ok(false);
        };
        let removed = types.remove(&address.concrete);
        if types.is_empty() {
            self.executables.behaviours.remove(&address.entity.id);
        }
        Ok(removed)
    }

    /// Lists persistent concrete attachments, regardless of execution availability.
    ///
    /// # Errors
    /// Rejects foreign or missing entities.
    pub fn behaviours(
        &self,
        entity: EntityHandle,
    ) -> Result<impl Iterator<Item = BehaviourRef> + '_, Error> {
        self.entity_values(entity)?;
        Ok(self
            .executables
            .behaviours
            .get(&entity.id)
            .into_iter()
            .flatten()
            .map(move |concrete| BehaviourRef {
                entity,
                concrete: concrete.clone(),
            }))
    }

    /// Discovers all attached behaviours implementing an exact inherited contract.
    /// Returns concrete addresses without automatically selecting an implementation.
    ///
    /// # Errors
    /// Rejects invalid entities and absent or non-interface contracts.
    #[cfg(test)]
    pub fn behaviours_implementing(
        &self,
        entity: EntityHandle,
        interface: &str,
    ) -> Result<impl Iterator<Item = BehaviourRef> + '_, Error> {
        let target = self
            .schemas
            .require_kind(interface, DeclarationKind::Interface)?;
        Ok(self
            .behaviours(entity)?
            .filter(move |address| self.schemas.implements(address.concrete_type(), &target)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorldStore;

    #[test]
    fn connection_exhaustion_preserves_existing_owners_and_registrations() {
        let schemas = framework_schema::compile_packages(&[framework_schema::SchemaSource {
            name: "execution.framework",
            text: "package test:execution@1.0.0; behaviour worker;",
        }])
        .unwrap();
        let mut store = WorldStore::new().unwrap();
        let id = store.create_world().unwrap();
        let world = store.world_mut(id).unwrap();
        world.install_packages(&schemas).unwrap();
        let executable = world
            .executable_type("test:execution@1.0.0/worker")
            .unwrap();
        let owner = world.connect_execution().unwrap();
        world.register_implementation(owner, &executable).unwrap();
        world.executables.execution.last_connection = u64::MAX;
        assert!(matches!(
            world.connect_execution(),
            Err(Error::IdentifierExhausted {
                scope: "execution connection"
            })
        ));
        assert_eq!(
            world.implementation_owner(&executable).unwrap(),
            Some(owner)
        );
        world.disconnect_execution(owner).unwrap();
        assert_eq!(world.implementation_owner(&executable).unwrap(), None);
    }
}
