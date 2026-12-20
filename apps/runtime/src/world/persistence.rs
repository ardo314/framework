//! Versioned, bounded snapshots; persistence scheduling/acknowledgement is separate.
#[cfg(test)]
use super::World;
use super::{EncodingLimits, WorldStore};
use crate::{EntityHandle, EntityId, Error, WorldId};
use framework_schema::{SchemaSource, compile_packages};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
};

const FORMAT: &str = "framework-world-snapshot-v1";
const MAGIC: &[u8; 8] = b"FWSNAP01";
const HEADER: usize = 8 + 8 + 32;

/// Bounds both snapshot construction and untrusted recovery input.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SnapshotLimits {
    pub max_bytes: usize,
    pub max_worlds: usize,
    pub max_entities_per_world: usize,
    pub max_packages_per_world: usize,
    pub value_encoding: EncodingLimits,
}
impl Default for SnapshotLimits {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_worlds: 256,
            max_entities_per_world: 100_000,
            max_packages_per_world: 1024,
            value_encoding: EncodingLimits::default(),
        }
    }
}

/// Snapshot failures never publish a partially restored store.
#[derive(Debug, thiserror::Error)]
pub enum PersistenceError {
    #[error("checkpoint storage I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("checkpoint storage is busy or requires stale lock recovery")]
    Busy,
    #[error("checkpoint content is unavailable: {0}")]
    Blob(#[from] crate::BlobError),
    #[error("invalid persistence configuration")]
    Configuration,
    #[error("persistence input is malformed, truncated or corrupt")]
    Integrity,
    #[error("unsupported persistence format")]
    Version,
    #[error("persistence resource limit exceeded")]
    Limit,
    #[error("invalid persisted world state: {0}")]
    World(#[from] Error),
    #[error("invalid persisted schema: {0}")]
    Schema(#[from] framework_schema::PackageError),
    #[error("invalid persisted component: {0}")]
    Value(#[from] super::EncodingError),
    #[error("persistence serialization failed: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    format: String,
    last_world: u64,
    worlds: Vec<StoredWorld>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredWorld {
    local: u64,
    last_entity: u64,
    packages: Vec<Package>,
    entities: Vec<Entity>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    entity_keys: Vec<(String, u64)>,
    services: Vec<String>,
    systems: Vec<String>,
    relationships: Vec<(u64, String, u64)>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    identity: String,
    fingerprint: String,
    source: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entity {
    id: u64,
    components: Vec<(String, Vec<u8>)>,
    behaviours: Vec<String>,
}

struct BoundedWriter {
    bytes: Vec<u8>,
    limit: usize,
}
impl Write for BoundedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::Error::other("snapshot limit exceeded"));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl WorldStore {
    /// Enumerates stored content identities for trusted checkpoint retention.
    /// This inspection confers no blob access authority.
    pub fn blob_keys(&self) -> Result<BTreeSet<[u8; 32]>, crate::BlobError> {
        let mut keys = BTreeSet::new();
        for world in self.worlds.values() {
            keys.extend(world.blob_keys()?);
        }
        Ok(keys)
    }
    /// Captures a consistent store while immutably borrowed. No file/network I/O.
    /// Includes schemas and persistent declarations; excludes all execution state.
    pub fn snapshot(&self, limits: SnapshotLimits) -> Result<Vec<u8>, PersistenceError> {
        self.snapshot_selected(None, limits)
    }

    #[cfg(test)]
    pub(crate) fn snapshot_world(
        &self,
        id: WorldId,
        limits: SnapshotLimits,
    ) -> Result<Vec<u8>, PersistenceError> {
        self.world(id)?;
        self.snapshot_selected(Some(id), limits)
    }

    fn snapshot_selected(
        &self,
        selected: Option<WorldId>,
        limits: SnapshotLimits,
    ) -> Result<Vec<u8>, PersistenceError> {
        let count = if selected.is_some() {
            1
        } else {
            self.worlds.len()
        };
        if count > limits.max_worlds || limits.max_bytes < HEADER {
            return Err(PersistenceError::Limit);
        }
        let mut worlds = Vec::new();
        let mut budget = limits.max_bytes;
        for (id, world) in &self.worlds {
            if selected.is_some_and(|selected| selected != *id) {
                continue;
            }
            if world.entities.len() > limits.max_entities_per_world
                || world.packages().count() > limits.max_packages_per_world
            {
                return Err(PersistenceError::Limit);
            }
            let packages = world
                .packages()
                .map(|p| {
                    charge(&mut budget, p.source().len())?;
                    charge(
                        &mut budget,
                        p.schema().package.len() + p.fingerprint().len() + 96,
                    )?;
                    Ok(Package {
                        identity: p.schema().package.clone(),
                        fingerprint: p.fingerprint().into(),
                        source: p.source().into(),
                    })
                })
                .collect::<Result<Vec<_>, PersistenceError>>()?;
            let codec = world.value_codec(limits.value_encoding)?;
            let mut entities = Vec::new();
            for (entity_id, values) in &world.entities {
                charge(&mut budget, 96)?;
                let mut components = Vec::new();
                for (id, value) in values {
                    let bytes = codec.encode_component(&world.component_type(id)?, value)?;
                    charge(&mut budget, bytes.len())?;
                    charge(&mut budget, id.len() + 64)?;
                    components.push((id.to_string(), bytes));
                }
                let handle = EntityHandle {
                    world: *id,
                    id: *entity_id,
                };
                entities.push(Entity {
                    id: entity_id.to_u64(),
                    components,
                    behaviours: world
                        .behaviours(handle)?
                        .map(|b| bounded_string(&mut budget, b.concrete_type()))
                        .collect::<Result<_, _>>()?,
                });
            }
            worlds.push(StoredWorld {
                local: if selected.is_some() { 1 } else { id.local },
                last_entity: world.last_entity,
                packages,
                entities,
                entity_keys: world
                    .entity_keys
                    .iter()
                    .map(|(key, id)| Ok((bounded_string(&mut budget, key)?, id.to_u64())))
                    .collect::<Result<_, PersistenceError>>()?,
                services: world
                    .services()
                    .map(|s| bounded_string(&mut budget, s.concrete_type()))
                    .collect::<Result<_, _>>()?,
                systems: world
                    .systems()
                    .map(|s| bounded_string(&mut budget, s.concrete_type()))
                    .collect::<Result<_, _>>()?,
                relationships: world
                    .relationships()
                    .map(|r| {
                        charge(&mut budget, 64)?;
                        Ok((
                            r.source().id().to_u64(),
                            bounded_string(&mut budget, r.relationship_type().id())?,
                            r.target().id().to_u64(),
                        ))
                    })
                    .collect::<Result<_, PersistenceError>>()?,
            });
        }
        let snapshot = Snapshot {
            format: FORMAT.into(),
            last_world: if selected.is_some() {
                1
            } else {
                self.last_world
            },
            worlds,
        };
        let mut output = BoundedWriter {
            bytes: Vec::new(),
            limit: limits.max_bytes - HEADER,
        };
        serde_json::to_writer(&mut output, &snapshot).map_err(|error| {
            if error.is_io() {
                PersistenceError::Limit
            } else {
                PersistenceError::Json(error)
            }
        })?;
        let payload = output.bytes;
        let mut bytes = Vec::with_capacity(HEADER + payload.len());
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        bytes.extend_from_slice(&Sha256::digest(&payload));
        bytes.extend_from_slice(&payload);
        Ok(bytes)
    }

    /// Validates and restores a whole store into fresh execution-local world identities.
    /// Restored worlds are inactive. No connections, registrations, lifecycle readiness,
    /// revision tokens, calls, subscriptions or streams are recovered.
    pub fn from_snapshot(bytes: &[u8], limits: SnapshotLimits) -> Result<Self, PersistenceError> {
        let snapshot = decode_snapshot(bytes, limits)?;
        Self::restore_snapshot(snapshot, Self::new()?, limits)
    }

    /// Builds an unpublished world directly in the destination context. Schema
    /// value decoding rebinds every address without copying an execution registry.
    #[cfg(test)]
    pub(crate) fn stage_world(
        &self,
        bytes: &[u8],
        limits: SnapshotLimits,
    ) -> Result<World, PersistenceError> {
        let mut snapshot = decode_snapshot(bytes, limits)?;
        if snapshot.worlds.len() != 1 || snapshot.last_world != 1 || snapshot.worlds[0].local != 1 {
            return Err(PersistenceError::Integrity);
        }
        let local = self
            .last_world
            .checked_add(1)
            .ok_or(Error::IdentifierExhausted { scope: "world" })?;
        snapshot.last_world = local;
        snapshot.worlds[0].local = local;
        let staged = Self {
            id: self.id,
            last_world: self.last_world,
            limits: self.limits,
            worlds: BTreeMap::new(),
        };
        let mut staged = Self::restore_snapshot(snapshot, staged, limits)?;
        let id = WorldId {
            store: self.id,
            local,
        };
        staged
            .worlds
            .remove(&id)
            .ok_or_else(|| Error::WorldNotFound(id).into())
    }

    #[cfg(test)]
    pub(crate) fn publish_world(&mut self, world: World) -> Result<WorldId, PersistenceError> {
        let local = self
            .last_world
            .checked_add(1)
            .ok_or(Error::IdentifierExhausted { scope: "world" })?;
        if world.id
            != (WorldId {
                store: self.id,
                local,
            })
        {
            return Err(PersistenceError::Integrity);
        }
        let id = world.id;
        self.worlds.insert(id, world);
        self.last_world = local;
        Ok(id)
    }

    fn restore_snapshot(
        snapshot: Snapshot,
        mut store: Self,
        limits: SnapshotLimits,
    ) -> Result<Self, PersistenceError> {
        if snapshot.worlds.len() > limits.max_worlds {
            return Err(PersistenceError::Limit);
        }
        let mut previous = 0;
        for stored in snapshot.worlds {
            if stored.local <= previous || stored.local > snapshot.last_world {
                return Err(PersistenceError::Integrity);
            }
            previous = stored.local;
            store.last_world = stored.local - 1;
            let id = store.create_world()?;
            let world = store.world_mut(id)?;
            if stored.entities.len() > limits.max_entities_per_world
                || stored.packages.len() > limits.max_packages_per_world
            {
                return Err(PersistenceError::Limit);
            }
            if !stored.packages.is_empty() {
                let sources: Vec<_> = stored
                    .packages
                    .iter()
                    .map(|p| SchemaSource {
                        name: p.identity.as_str(),
                        text: &p.source,
                    })
                    .collect();
                let packages = compile_packages(&sources)?;
                if packages.packages().len() != stored.packages.len() {
                    return Err(PersistenceError::Integrity);
                }
                for package in &stored.packages {
                    if packages
                        .package(&package.identity)
                        .is_none_or(|p| p.fingerprint() != package.fingerprint)
                    {
                        return Err(PersistenceError::Integrity);
                    }
                }
                world.install_packages(&packages)?;
            }
            let mut previous_entity = 0;
            for entity in &stored.entities {
                if entity.id <= previous_entity || entity.id > stored.last_entity {
                    return Err(PersistenceError::Integrity);
                }
                previous_entity = entity.id;
                world.entities.insert(EntityId(entity.id), BTreeMap::new());
            }
            world.last_entity = stored.last_entity;
            if stored.entity_keys.len() > stored.entities.len() {
                return Err(PersistenceError::Integrity);
            }
            let mut keys = BTreeSet::new();
            for (key, local_id) in stored.entity_keys {
                if !keys.insert(key.clone()) {
                    return Err(PersistenceError::Integrity);
                }
                world.get_or_create_entity(&key, Some(world.entity(EntityId(local_id))?))?;
            }
            for entity in stored.entities {
                let handle = world.entity(EntityId(entity.id))?;
                let mut seen_components = BTreeSet::new();
                for (id, bytes) in entity.components {
                    if !seen_components.insert(id.clone()) {
                        return Err(PersistenceError::Integrity);
                    }
                    let component = world.component_type(&id)?;
                    let value = world
                        .value_codec(limits.value_encoding)?
                        .decode_component(&component, &bytes)?;
                    world.set_component(handle, &component, value)?;
                }
                unique(&entity.behaviours)?;
                for behaviour in entity.behaviours {
                    world.attach_behaviour(handle, &behaviour)?;
                }
            }
            unique(&stored.services)?;
            unique(&stored.systems)?;
            for service in stored.services {
                world.declare_service(&service)?;
            }
            for system in stored.systems {
                world.declare_system(&system)?;
            }
            let mut edges = BTreeSet::new();
            for (source, relationship, target) in stored.relationships {
                if !edges.insert((source, relationship.clone(), target)) {
                    return Err(PersistenceError::Integrity);
                }
                let ty = world.relationship_type(&relationship)?;
                world.add_relationship(
                    world.entity(EntityId(source))?,
                    &ty,
                    world.entity(EntityId(target))?,
                )?;
            }
        }
        store.last_world = snapshot.last_world;
        Ok(store)
    }
}
fn unique(values: &[String]) -> Result<(), PersistenceError> {
    let mut set = BTreeSet::new();
    if values.iter().any(|value| !set.insert(value)) {
        return Err(PersistenceError::Integrity);
    }
    Ok(())
}

fn charge(budget: &mut usize, bytes: usize) -> Result<(), PersistenceError> {
    *budget = budget.checked_sub(bytes).ok_or(PersistenceError::Limit)?;
    Ok(())
}
fn bounded_string(budget: &mut usize, value: &str) -> Result<String, PersistenceError> {
    charge(budget, value.len())?;
    charge(budget, 24)?;
    Ok(value.into())
}

fn decode_snapshot(bytes: &[u8], limits: SnapshotLimits) -> Result<Snapshot, PersistenceError> {
    if bytes.len() > limits.max_bytes {
        return Err(PersistenceError::Limit);
    }
    if bytes.len() < HEADER {
        return Err(PersistenceError::Integrity);
    }
    if &bytes[..8] != MAGIC {
        return Err(PersistenceError::Version);
    }
    let length = u64::from_be_bytes(
        bytes[8..16]
            .try_into()
            .map_err(|_| PersistenceError::Integrity)?,
    );
    let payload = &bytes[HEADER..];
    if length != payload.len() as u64 || Sha256::digest(payload).as_slice() != &bytes[16..HEADER] {
        return Err(PersistenceError::Integrity);
    }
    let snapshot: Snapshot = serde_json::from_slice(payload)?;
    if snapshot.format != FORMAT {
        return Err(PersistenceError::Version);
    }
    if snapshot.worlds.len() > limits.max_worlds {
        return Err(PersistenceError::Limit);
    }
    Ok(snapshot)
}
