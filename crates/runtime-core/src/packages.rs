//! Complete single-world packages. All slow I/O uses owned plans, not world borrows.
#![doc = include_str!("../../../docs/world-packages.md")]
use crate::{
    BlobError, BlobStore, PersistenceError, SnapshotLimits, WorldId, WorldStore, blobs::BlobExport,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
};

const MAGIC: &[u8; 8] = b"FWWORLD1";
const FORMAT: &str = "framework-world-package-v1";

/// Independent bounds for metadata, state and streamed content.
#[derive(Debug, Clone, Copy)]
pub struct WorldPackageLimits {
    pub snapshot: SnapshotLimits,
    pub max_manifest_bytes: usize,
    pub max_blobs: usize,
    pub max_blob_bytes: u64,
    pub max_total_blob_bytes: u64,
}
impl Default for WorldPackageLimits {
    fn default() -> Self {
        Self {
            snapshot: SnapshotLimits::default(),
            max_manifest_bytes: 1024 * 1024,
            max_blobs: 4096,
            max_blob_bytes: 16 * 1024 * 1024 * 1024,
            max_total_blob_bytes: 64 * 1024 * 1024 * 1024,
        }
    }
}
#[derive(Debug, thiserror::Error)]
pub enum WorldPackageError {
    #[error("world package I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("world package metadata is invalid: {0}")]
    Metadata(#[from] serde_json::Error),
    #[error("world package state is invalid: {0}")]
    State(#[from] PersistenceError),
    #[error("world package content is unavailable: {0}")]
    Blob(#[from] BlobError),
    #[error("world package context is invalid: {0}")]
    World(#[from] crate::Error),
    #[error("world package is corrupt, incomplete or has unexpected artifacts")]
    Integrity,
    #[error("unsupported world package version")]
    Version,
    #[error("world package resource limit exceeded")]
    Limit,
    #[error("world package operation is busy")]
    Busy,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: String,
    state_length: u64,
    state_sha256: [u8; 32],
    blobs: Vec<Object>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Object {
    sha256: [u8; 32],
    length: u64,
}

/// Owned consistent capture with scoped content leases. After capture, release all
/// world access before writing. Leases protect bytes even if live roots disappear.
#[derive(Debug)]
pub struct WorldExport {
    state: Vec<u8>,
    manifest: Manifest,
    content: Option<BlobExport>,
    limits: WorldPackageLimits,
}
impl WorldStore {
    /// Captures only this world's schemas/state and referenced content authority.
    /// Does not open blob files or perform filesystem/network I/O.
    pub fn prepare_world_export(
        &self,
        id: WorldId,
        blobs: Option<&BlobStore>,
        limits: WorldPackageLimits,
    ) -> Result<WorldExport, WorldPackageError> {
        let world = self.world(id)?;
        let keys = world.blob_keys()?;
        if keys.len() > limits.max_blobs {
            return Err(WorldPackageError::Limit);
        }
        let state = self.snapshot_world(id, limits.snapshot)?;
        let content = if keys.is_empty() {
            None
        } else {
            Some(blobs.ok_or(BlobError::Unavailable)?.lease(id, &keys)?)
        };
        let objects = content
            .as_ref()
            .map(|lease| {
                lease
                    .objects()
                    .iter()
                    .map(|(key, length)| Object {
                        sha256: *key,
                        length: *length,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let manifest = Manifest {
            format: FORMAT.into(),
            state_length: state.len() as u64,
            state_sha256: Sha256::digest(&state).into(),
            blobs: objects,
        };
        validate_manifest(&manifest, limits)?;
        Ok(WorldExport {
            state,
            manifest,
            content,
            limits,
        })
    }
    /// Copies mutable state and shares immutable content in this store. The clone
    /// is inactive, has fresh context, and has no implementation registrations.
    pub fn clone_world(
        &mut self,
        source: WorldId,
        blobs: Option<&mut BlobStore>,
        limits: WorldPackageLimits,
    ) -> Result<WorldId, WorldPackageError> {
        let export = self.prepare_world_export(source, blobs.as_deref(), limits)?;
        export.into_clone().restore(self, blobs)
    }
}
impl WorldExport {
    /// Writes a complete package with bounded content buffers. A failure can leave
    /// a partial output; publish files only after successful write/flush and host sync.
    pub fn write_to(&self, output: &mut impl Write) -> Result<(), WorldPackageError> {
        let manifest = serde_json::to_vec(&self.manifest)?;
        if manifest.len() > self.limits.max_manifest_bytes {
            return Err(WorldPackageError::Limit);
        }
        output.write_all(MAGIC)?;
        output.write_all(&(manifest.len() as u64).to_be_bytes())?;
        output.write_all(&Sha256::digest(&manifest))?;
        output.write_all(&manifest)?;
        output.write_all(&self.state)?;
        for object in &self.manifest.blobs {
            self.content
                .as_ref()
                .ok_or(BlobError::Unavailable)?
                .write_object(&object.sha256, output)?;
        }
        output.flush()?;
        Ok(())
    }
    /// Reuses captured state/content proofs without copying blob bytes or doing I/O.
    pub fn into_clone(self) -> PreparedWorld {
        PreparedWorld {
            state: self.state,
            content: self.content.into_iter().collect(),
            limits: self.limits,
        }
    }
}

/// Fully validated unpublished state with leased content. Dropping it grants no
/// world access; verified unreferenced imported bytes can be collected afterward.
#[derive(Debug)]
pub struct PreparedWorld {
    state: Vec<u8>,
    content: Vec<BlobExport>,
    limits: WorldPackageLimits,
}
impl PreparedWorld {
    /// Reads and verifies the entire package before returning. Existing worlds are
    /// never borrowed. Content is staged incrementally with bounded buffers and no
    /// durable client grants. This is blocking host I/O, not a live wire operation.
    pub fn read_from(
        input: &mut impl Read,
        mut blobs: Option<&mut BlobStore>,
        limits: WorldPackageLimits,
    ) -> Result<Self, WorldPackageError> {
        let mut header = [0; 48];
        exact(input, &mut header)?;
        if &header[..8] != MAGIC {
            return Err(WorldPackageError::Version);
        }
        let length = u64::from_be_bytes(
            header[8..16]
                .try_into()
                .map_err(|_| WorldPackageError::Integrity)?,
        );
        let length = usize::try_from(length).map_err(|_| WorldPackageError::Limit)?;
        if length > limits.max_manifest_bytes {
            return Err(WorldPackageError::Limit);
        }
        let mut encoded = vec![0; length];
        exact(input, &mut encoded)?;
        if Sha256::digest(&encoded).as_slice() != &header[16..] {
            return Err(WorldPackageError::Integrity);
        }
        let manifest: Manifest = serde_json::from_slice(&encoded)?;
        validate_manifest(&manifest, limits)?;
        let length =
            usize::try_from(manifest.state_length).map_err(|_| WorldPackageError::Limit)?;
        let mut state = vec![0; length];
        exact(input, &mut state)?;
        if <[u8; 32]>::from(Sha256::digest(&state)) != manifest.state_sha256 {
            return Err(WorldPackageError::Integrity);
        }
        let staging = WorldStore::new()?;
        let world = staging.stage_world(&state, limits.snapshot)?;
        let expected: BTreeSet<_> = manifest.blobs.iter().map(|object| object.sha256).collect();
        if expected != world.blob_keys()? {
            return Err(WorldPackageError::Integrity);
        }
        let mut content = Vec::new();
        let mut buffer = [0; 64 * 1024];
        for object in manifest.blobs {
            let blobs = blobs.as_deref_mut().ok_or(BlobError::Unavailable)?;
            let chunk = blobs.limits().max_chunk_bytes.min(buffer.len());
            let mut upload = blobs.begin_upload(world.id(), object.length, object.sha256)?;
            let mut left = object.length;
            while left != 0 {
                let size = left.min(chunk as u64) as usize;
                exact(input, &mut buffer[..size])?;
                upload.write_chunk(&buffer[..size])?;
                left -= size as u64;
            }
            upload.finish()?;
            let lease = blobs.lease(world.id(), &BTreeSet::from([object.sha256]));
            // Temporary context grants never escape preparation, including on errors.
            blobs.forget_world(world.id());
            content.push(lease?);
        }
        let mut trailing = [0];
        loop {
            match input.read(&mut trailing) {
                Ok(0) => break,
                Ok(_) => return Err(WorldPackageError::Integrity),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(Self {
            state,
            content,
            limits,
        })
    }
    /// Publishes one fresh inactive world only after all state/content checks pass.
    /// This performs no filesystem/network I/O. Unrelated destination worlds survive
    /// failures unchanged. Blob proofs must belong to this exact destination store.
    pub fn restore(
        self,
        worlds: &mut WorldStore,
        mut blobs: Option<&mut BlobStore>,
    ) -> Result<WorldId, WorldPackageError> {
        let world = worlds.stage_world(&self.state, self.limits.snapshot)?;
        let keys = world.blob_keys()?;
        let proved: BTreeSet<_> = self
            .content
            .iter()
            .flat_map(|lease| lease.objects().keys().copied())
            .collect();
        if proved != keys {
            return Err(WorldPackageError::Integrity);
        }
        if !keys.is_empty() {
            let blobs = blobs.as_deref_mut().ok_or(BlobError::Unavailable)?;
            if self.content.iter().any(|lease| !lease.belongs_to(blobs)) {
                return Err(BlobError::Unavailable.into());
            }
            blobs.restore_world(&world)?;
        }
        let id = world.id();
        match worlds.publish_world(world) {
            Ok(id) => Ok(id),
            Err(error) => {
                if let Some(blobs) = blobs {
                    blobs.forget_world(id);
                }
                Err(error.into())
            }
        }
    }
}
fn validate_manifest(
    manifest: &Manifest,
    limits: WorldPackageLimits,
) -> Result<(), WorldPackageError> {
    if manifest.format != FORMAT {
        return Err(WorldPackageError::Version);
    }
    if manifest.state_length > limits.snapshot.max_bytes as u64
        || manifest.blobs.len() > limits.max_blobs
    {
        return Err(WorldPackageError::Limit);
    }
    let mut previous = None;
    let mut total = 0u64;
    for object in &manifest.blobs {
        if previous.is_some_and(|previous| previous >= object.sha256) {
            return Err(WorldPackageError::Integrity);
        }
        previous = Some(object.sha256);
        if object.length > limits.max_blob_bytes {
            return Err(WorldPackageError::Limit);
        }
        total = total
            .checked_add(object.length)
            .ok_or(WorldPackageError::Limit)?;
        if total > limits.max_total_blob_bytes {
            return Err(WorldPackageError::Limit);
        }
    }
    Ok(())
}
fn exact(input: &mut impl Read, output: &mut [u8]) -> Result<(), WorldPackageError> {
    input.read_exact(output).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            WorldPackageError::Integrity
        } else {
            error.into()
        }
    })
}
