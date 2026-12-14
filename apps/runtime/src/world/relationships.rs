use super::World;
use crate::{EntityHandle, EntityId, Error, RelationshipType};
use framework_schema::DeclarationKind;
use std::{collections::BTreeSet, sync::Arc};

/// A directed, payload-free edge with identity (source, exact type, target).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relationship {
    source: EntityHandle,
    relationship: RelationshipType,
    target: EntityHandle,
}

impl Relationship {
    /// Returns the source in its containing world.
    pub fn source(&self) -> EntityHandle {
        self.source
    }
    /// Returns the exact world-bound relationship type.
    pub fn relationship_type(&self) -> &RelationshipType {
        &self.relationship
    }
    /// Returns the target in its containing world.
    pub fn target(&self) -> EntityHandle {
        self.target
    }
}

/// Both directions are indexed for one-hop reads without scanning unrelated edges.
#[derive(Debug, Default)]
pub(super) struct Relationships {
    outgoing: BTreeSet<(EntityId, Arc<str>, EntityId)>,
    incoming: BTreeSet<(EntityId, Arc<str>, EntityId)>,
}

impl Relationships {
    pub(super) fn neighbours(
        &self,
        entity: EntityId,
        relationship: Arc<str>,
        incoming: bool,
    ) -> impl Iterator<Item = EntityId> + '_ {
        let index = if incoming {
            &self.incoming
        } else {
            &self.outgoing
        };
        let start = (entity, relationship.clone(), EntityId(0));
        let end = (entity, relationship, EntityId(u64::MAX));
        index.range(start..=end).map(|(_, _, id)| *id)
    }
    pub(super) fn remove_entity(&mut self, entity: EntityId) {
        self.outgoing
            .retain(|(source, _, target)| *source != entity && *target != entity);
        self.incoming
            .retain(|(target, _, source)| *target != entity && *source != entity);
    }
}

impl World {
    /// Resolves an exact installed relationship schema into a world-bound handle.
    /// This does not create entities or edges.
    ///
    /// # Errors
    /// Rejects uninstalled declarations and non-relationship kinds.
    pub fn relationship_type(&self, id: &str) -> Result<RelationshipType, Error> {
        Ok(RelationshipType {
            world: self.id,
            id: self
                .schemas
                .require_kind(id, DeclarationKind::Relationship)?,
        })
    }

    /// Adds a directed edge, returning false if the same tuple already exists.
    /// Multiple targets, self-edges and cycles are allowed. There is no edge payload.
    ///
    /// # Errors
    /// Rejects foreign/missing endpoints or foreign/uninstalled/wrong-kind types
    /// before publishing either direction of the edge.
    pub fn add_relationship(
        &mut self,
        source: EntityHandle,
        relationship: &RelationshipType,
        target: EntityHandle,
    ) -> Result<bool, Error> {
        self.check_edge(source, relationship, target)?;
        let inserted =
            self.relationships
                .outgoing
                .insert((source.id, relationship.id.clone(), target.id));
        if inserted {
            self.relationships
                .incoming
                .insert((target.id, relationship.id.clone(), source.id));
        }
        Ok(inserted)
    }

    /// Removes only the named directed tuple, returning false if it was absent.
    ///
    /// # Errors
    /// Rejects invalid endpoints/types before changing either direction's index.
    pub fn remove_relationship(
        &mut self,
        source: EntityHandle,
        relationship: &RelationshipType,
        target: EntityHandle,
    ) -> Result<bool, Error> {
        self.check_edge(source, relationship, target)?;
        let removed =
            self.relationships
                .outgoing
                .remove(&(source.id, relationship.id.clone(), target.id));
        self.relationships
            .incoming
            .remove(&(target.id, relationship.id.clone(), source.id));
        Ok(removed)
    }

    /// Lists all directed edges without selecting a graph hierarchy or decoding data.
    pub fn relationships(&self) -> impl Iterator<Item = Relationship> + '_ {
        self.relationships
            .outgoing
            .iter()
            .map(|(source, relationship, target)| Relationship {
                source: EntityHandle {
                    world: self.id,
                    id: *source,
                },
                relationship: RelationshipType {
                    world: self.id,
                    id: relationship.clone(),
                },
                target: EntityHandle {
                    world: self.id,
                    id: *target,
                },
            })
    }

    /// Lists one-hop targets of the exact relationship type, once per target.
    ///
    /// # Errors
    /// Rejects foreign/missing entities and invalid relationship types.
    #[cfg(test)]
    pub fn relationship_targets(
        &self,
        source: EntityHandle,
        relationship: &RelationshipType,
    ) -> Result<impl Iterator<Item = EntityHandle> + '_, Error> {
        self.entity_values(source)?;
        self.check_relationship_type(relationship)?;
        Ok(self
            .relationships
            .neighbours(source.id, relationship.id.clone(), false)
            .map(|id| EntityHandle { world: self.id, id }))
    }

    /// Lists one-hop sources of the exact relationship type, once per source.
    ///
    /// # Errors
    /// Rejects foreign/missing entities and invalid relationship types.
    #[cfg(test)]
    pub fn relationship_sources(
        &self,
        target: EntityHandle,
        relationship: &RelationshipType,
    ) -> Result<impl Iterator<Item = EntityHandle> + '_, Error> {
        self.entity_values(target)?;
        self.check_relationship_type(relationship)?;
        Ok(self
            .relationships
            .neighbours(target.id, relationship.id.clone(), true)
            .map(|id| EntityHandle { world: self.id, id }))
    }

    fn check_edge(
        &self,
        source: EntityHandle,
        relationship: &RelationshipType,
        target: EntityHandle,
    ) -> Result<(), Error> {
        self.entity_values(source)?;
        self.entity_values(target)?;
        self.check_relationship_type(relationship)
    }

    fn check_relationship_type(&self, relationship: &RelationshipType) -> Result<(), Error> {
        self.local(relationship.world)?;
        self.schemas
            .require_kind(relationship.id(), DeclarationKind::Relationship)?;
        Ok(())
    }
}
