//! Single-writer filesystem content storage. Embedders must offload these blocking APIs.
use crate::{BlobRef, World, WorldId, WorldStore};
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::sync::Mutex;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

type Key = [u8; 32];

/// Resource policy for local content, independent of schema identity.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BlobLimits {
    /// Bounds object and world-grant metadata independently of content bytes.
    pub max_objects: usize,
    pub max_grants: usize,
    pub max_blob_bytes: u64,
    pub max_store_bytes: u64,
    pub max_chunk_bytes: usize,
    /// Time to attach a completed upload to world data before collection.
    pub staging_lifetime: Duration,
}
impl Default for BlobLimits {
    fn default() -> Self {
        Self {
            max_objects: 65_536,
            max_grants: 65_536,
            max_blob_bytes: 16 * 1024 * 1024 * 1024,
            max_store_bytes: 64 * 1024 * 1024 * 1024,
            max_chunk_bytes: 64 * 1024,
            staging_lifetime: Duration::from_secs(60),
        }
    }
}

/// Content boundary failures. A digest is identity, never access authority.
#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    #[error("blob storage I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("blob store is already open (or requires stale lock recovery)")]
    Busy,
    #[error("blob resource limit exceeded")]
    Limit,
    #[error("blob length or SHA-256 integrity mismatch")]
    Integrity,
    #[error("blob is unavailable in this world")]
    Unavailable,
    #[error("blob range is outside the content")]
    Range,
}

/// Immutable SHA-256 objects in an exclusively owned directory.
/// World grants are execution-local; durable world restoration belongs to #18/#19.
#[derive(Debug)]
pub struct BlobStore {
    root: PathBuf,
    // Export/import leases keep exclusive directory ownership after this owner drops.
    _directory: Arc<DirectoryLock>,
    limits: BlobLimits,
    sizes: BTreeMap<Key, u64>,
    grants: BTreeMap<WorldId, BTreeMap<Key, Instant>>,
    checkpoint_roots: BTreeSet<Key>,
    #[cfg(test)]
    leases: Arc<Mutex<BTreeMap<Key, usize>>>,
    next_upload: u64,
}

impl BlobStore {
    /// Opens a private content directory. Only one owner may open it at a time.
    /// Validates all existing objects in bounded memory before admitting access.
    /// A crash leaves `.lock`; a host must establish exclusive ownership and remove
    /// that stale lock before reopening. Unknown files are never deleted.
    pub fn open(root: impl AsRef<Path>, limits: BlobLimits) -> Result<Self, BlobError> {
        if limits.max_chunk_bytes == 0 || limits.max_blob_bytes > limits.max_store_bytes {
            return Err(BlobError::Limit);
        }
        fs::create_dir_all(root.as_ref())?;
        let root = fs::canonicalize(root)?;
        let lock = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join(".lock"))
        {
            Ok(lock) => lock,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(BlobError::Busy),
            Err(e) => return Err(e.into()),
        };
        let mut store = Self {
            _directory: Arc::new(DirectoryLock {
                root: root.clone(),
                file: Some(lock),
            }),
            root,
            limits,
            sizes: BTreeMap::new(),
            grants: BTreeMap::new(),
            checkpoint_roots: BTreeSet::new(),
            #[cfg(test)]
            leases: Arc::new(Mutex::new(BTreeMap::new())),
            next_upload: 0,
        };
        let mut total = 0u64;
        for entry in fs::read_dir(&store.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if entry.file_type()?.is_symlink() {
                return Err(BlobError::Integrity);
            }
            if name.starts_with("upload-") && name.ends_with(".tmp") {
                fs::remove_file(entry.path())?;
                continue;
            }
            let Some(key) = parse_key(name) else { continue };
            if !entry.file_type()?.is_file() {
                return Err(BlobError::Integrity);
            }
            let (actual, size) = hash_file(&entry.path(), limits.max_blob_bytes)?;
            if actual != key {
                return Err(BlobError::Integrity);
            }
            total = total.checked_add(size).ok_or(BlobError::Limit)?;
            if total > limits.max_store_bytes {
                return Err(BlobError::Limit);
            }
            store.sizes.insert(key, size);
            if store.sizes.len() > limits.max_objects {
                return Err(BlobError::Limit);
            }
        }
        Ok(store)
    }

    /// Begins a bounded sequential upload to one world. Dropping it aborts staging.
    /// No world borrow is retained while writing bytes. Finish verifies exact length
    /// and the caller's digest, syncs the file and atomically publishes it.
    pub fn begin_upload(
        &mut self,
        world: WorldId,
        length: u64,
        sha256: [u8; 32],
    ) -> Result<BlobUpload<'_>, BlobError> {
        let used: u64 = self.sizes.values().sum();
        self.check_grant_capacity(world, &sha256)?;
        if !self.sizes.contains_key(&sha256) && self.sizes.len() >= self.limits.max_objects {
            return Err(BlobError::Limit);
        }
        if length > self.limits.max_blob_bytes
            || length > self.limits.max_store_bytes.saturating_sub(used)
        {
            return Err(BlobError::Limit);
        }
        self.next_upload = self.next_upload.checked_add(1).ok_or(BlobError::Limit)?;
        let path = self.root.join(format!("upload-{}.tmp", self.next_upload));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(BlobUpload {
            world,
            store: self,
            file: Some(file),
            path,
            length,
            sha256,
            written: 0,
            hash: Sha256::new(),
        })
    }

    /// Reads at most one configured chunk into caller-owned memory.
    /// A forged/world-rebound reference does not confer access to existing content.
    pub fn read_range(
        &self,
        world: WorldId,
        reference: &BlobRef,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, BlobError> {
        let key = self.authorized(world, reference)?;
        if output.len() > self.limits.max_chunk_bytes {
            return Err(BlobError::Limit);
        }
        let size = self.sizes.get(&key).ok_or(BlobError::Unavailable)?;
        if offset > *size {
            return Err(BlobError::Range);
        }
        let count = usize::try_from((*size - offset).min(output.len() as u64))
            .map_err(|_| BlobError::Limit)?;
        let mut file = File::open(self.root.join(key_name(&key)))?;
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut output[..count])?;
        Ok(count)
    }

    /// Returns content length only after world-scoped authorization.
    pub fn length(&self, world: WorldId, reference: &BlobRef) -> Result<u64, BlobError> {
        let key = self.authorized(world, reference)?;
        self.sizes.get(&key).copied().ok_or(BlobError::Unavailable)
    }

    /// Host-only recovery hook. Grants access to verified content referenced by a
    /// trusted restored world. Never call this on behalf of an untrusted request:
    /// merely storing a digest in a component must not confer content authority.
    /// All referenced objects must exist before any grant is installed.
    pub fn restore_world(&mut self, world: &World) -> Result<(), BlobError> {
        let keys = world.blob_keys()?;
        if keys.iter().any(|key| !self.sizes.contains_key(key)) {
            return Err(BlobError::Unavailable);
        }
        let current: usize = self.grants.values().map(BTreeMap::len).sum();
        let additional = keys
            .iter()
            .filter(|key| {
                !self
                    .grants
                    .get(&world.id())
                    .is_some_and(|grants| grants.contains_key(*key))
            })
            .count();
        if additional > self.limits.max_grants.saturating_sub(current) {
            return Err(BlobError::Limit);
        }
        let now = Instant::now();
        let grants = self.grants.entry(world.id()).or_default();
        for key in keys {
            grants.entry(key).or_insert(now);
        }
        Ok(())
    }

    /// Host-only clone hook: shares immutable bytes after checking source authority.
    /// The returned reference must be attached to target world data before collection.
    /// This does not clone world state or grant a client cross-world access.
    #[cfg(test)]
    pub fn share(
        &mut self,
        source: WorldId,
        target: WorldId,
        reference: &BlobRef,
    ) -> Result<BlobRef, BlobError> {
        let key = self.authorized(source, reference)?;
        self.check_grant_capacity(target, &key)?;
        let expires = Instant::now()
            .checked_add(self.limits.staging_lifetime)
            .ok_or(BlobError::Limit)?;
        self.grants.entry(target).or_default().insert(key, expires);
        Ok(BlobRef {
            world: target,
            key: key.to_vec().into(),
        })
    }

    /// Collects content unreferenced by any world after its staging grace period.
    /// The complete owning world store is borrowed throughout mark/sweep, preventing
    /// mutations racing collection. References outside world data are not roots.
    /// Grants from other stores reject collection rather than losing their content.
    #[cfg(test)]
    pub fn collect(&mut self, worlds: &WorldStore) -> Result<usize, BlobError> {
        let ids: BTreeSet<_> = worlds.worlds().collect();
        if self.grants.keys().any(|id| !ids.contains(id)) {
            return Err(BlobError::Unavailable);
        }
        let now = Instant::now();
        let mut live = self.checkpoint_roots.clone();
        live.extend(
            self.leases
                .lock()
                .map_err(|_| BlobError::Unavailable)?
                .keys()
                .copied(),
        );
        for (id, grants) in &mut self.grants {
            let world = worlds.world(*id).map_err(|_| BlobError::Unavailable)?;
            let roots = world.blob_keys()?;
            grants.retain(|key, expires| roots.contains(key) || *expires > now);
            live.extend(grants.keys().copied());
        }
        let dead: Vec<_> = self
            .sizes
            .keys()
            .filter(|key| !live.contains(*key))
            .copied()
            .collect();
        let mut removed = 0;
        for key in dead {
            fs::remove_file(self.root.join(key_name(&key)))?;
            self.sizes.remove(&key);
            removed += 1;
        }
        Ok(removed)
    }

    fn authorized(&self, world: WorldId, reference: &BlobRef) -> Result<Key, BlobError> {
        if reference.world() != world {
            return Err(BlobError::Unavailable);
        }
        let key: Key = reference
            .key()
            .try_into()
            .map_err(|_| BlobError::Unavailable)?;
        if !self
            .grants
            .get(&world)
            .is_some_and(|grants| grants.contains_key(&key))
        {
            return Err(BlobError::Unavailable);
        }
        Ok(key)
    }

    fn check_grant_capacity(&self, world: WorldId, key: &Key) -> Result<(), BlobError> {
        if !self
            .grants
            .get(&world)
            .is_some_and(|grants| grants.contains_key(key))
            && self.grants.values().map(BTreeMap::len).sum::<usize>() >= self.limits.max_grants
        {
            return Err(BlobError::Limit);
        }
        Ok(())
    }

    /// Host-only: protects all content reachable from retained recovery checkpoints.
    /// Call while excluding collection and replace only after checkpoint publication.
    /// This grants no client/world access. All keys must name existing objects.
    pub fn set_checkpoint_roots(&mut self, roots: BTreeSet<[u8; 32]>) -> Result<(), BlobError> {
        if roots.iter().any(|key| !self.sizes.contains_key(key)) {
            return Err(BlobError::Unavailable);
        }
        self.checkpoint_roots = roots;
        Ok(())
    }

    /// Checks that current world roots have actual content and world authorization
    /// before the host checkpoints them. Storing a digest never grants authority.
    pub fn validate_world_roots(&self, worlds: &WorldStore) -> Result<(), BlobError> {
        for id in worlds.worlds() {
            for key in worlds
                .world(id)
                .map_err(|_| BlobError::Unavailable)?
                .blob_keys()?
            {
                let reference = BlobRef {
                    world: id,
                    key: key.to_vec().into(),
                };
                let key = self.authorized(id, &reference)?;
                if !self.sizes.contains_key(&key) {
                    return Err(BlobError::Unavailable);
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn limits(&self) -> BlobLimits {
        self.limits
    }

    #[cfg(test)]
    pub(crate) fn forget_world(&mut self, world: WorldId) {
        self.grants.remove(&world);
    }

    /// Captures authority and lifetime without opening files or retaining a world borrow.
    #[cfg(test)]
    pub(crate) fn lease(
        &self,
        world: WorldId,
        keys: &BTreeSet<Key>,
    ) -> Result<BlobExport, BlobError> {
        let mut objects = BTreeMap::new();
        for key in keys {
            let reference = BlobRef {
                world,
                key: key.to_vec().into(),
            };
            objects.insert(*key, self.length(world, &reference)?);
        }
        let mut counts = self.leases.lock().map_err(|_| BlobError::Unavailable)?;
        if keys.iter().any(|key| counts.get(key) == Some(&usize::MAX)) {
            return Err(BlobError::Limit);
        }
        for key in keys {
            *counts.entry(*key).or_default() += 1;
        }
        drop(counts);
        Ok(BlobExport {
            _directory: self._directory.clone(),
            objects,
            pins: BlobPins {
                keys: keys.clone(),
                counts: self.leases.clone(),
            },
        })
    }
}

#[derive(Debug)]
struct DirectoryLock {
    root: PathBuf,
    file: Option<File>,
}
impl Drop for DirectoryLock {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(self.root.join(".lock"));
    }
}

#[derive(Debug)]
#[cfg(test)]
struct BlobPins {
    keys: BTreeSet<Key>,
    counts: Arc<Mutex<BTreeMap<Key, usize>>>,
}
#[cfg(test)]
impl Drop for BlobPins {
    fn drop(&mut self) {
        if let Ok(mut counts) = self.counts.lock() {
            for key in &self.keys {
                if let std::collections::btree_map::Entry::Occupied(mut count) = counts.entry(*key)
                {
                    if *count.get() > 1 {
                        *count.get_mut() -= 1;
                    } else {
                        count.remove();
                    }
                }
            }
        } // Poisoning retains roots rather than risking premature collection.
    }
}

#[derive(Debug)]
#[cfg(test)]
pub(crate) struct BlobExport {
    _directory: Arc<DirectoryLock>,
    objects: BTreeMap<Key, u64>,
    pins: BlobPins,
}
#[cfg(test)]
impl BlobExport {
    #[cfg(test)]
    pub(crate) fn objects(&self) -> &BTreeMap<Key, u64> {
        &self.objects
    }
    #[cfg(test)]
    pub(crate) fn belongs_to(&self, store: &BlobStore) -> bool {
        Arc::ptr_eq(&self.pins.counts, &store.leases)
            && self
                .objects
                .iter()
                .all(|(key, size)| store.sizes.get(key) == Some(size))
    }
    #[cfg(test)]
    pub(crate) fn write_object(&self, key: &Key, output: &mut impl Write) -> Result<(), BlobError> {
        let size = self.objects.get(key).ok_or(BlobError::Unavailable)?;
        let (actual, length) = copy_file(&self._directory.root.join(key_name(key)), *size, output)?;
        if actual != *key || length != *size {
            return Err(BlobError::Integrity);
        }
        Ok(())
    }
}

/// One sequential upload. A failed chunk write retires the upload; retry with a new one.
#[derive(Debug)]
pub struct BlobUpload<'a> {
    store: &'a mut BlobStore,
    world: WorldId,
    file: Option<File>,
    path: PathBuf,
    length: u64,
    sha256: Key,
    written: u64,
    hash: Sha256,
}
impl BlobUpload<'_> {
    /// Appends a bounded chunk. Limits are checked before any write.
    pub fn write_chunk(&mut self, bytes: &[u8]) -> Result<(), BlobError> {
        if bytes.len() > self.store.limits.max_chunk_bytes
            || bytes.len() as u64 > self.length - self.written
        {
            return Err(BlobError::Limit);
        }
        let file = self.file.as_mut().ok_or(BlobError::Unavailable)?;
        if let Err(e) = file.write_all(bytes) {
            drop(self.file.take());
            return Err(e.into());
        }
        self.hash.update(bytes);
        self.written += bytes.len() as u64;
        Ok(())
    }
    /// Verifies and atomically publishes immutable bytes, returning a scoped reference.
    /// Interrupted and invalid uploads never publish readable objects.
    pub fn finish(mut self) -> Result<BlobRef, BlobError> {
        let expires = Instant::now()
            .checked_add(self.store.limits.staging_lifetime)
            .ok_or(BlobError::Limit)?;
        if self.written != self.length || Key::from(self.hash.clone().finalize()) != self.sha256 {
            return Err(BlobError::Integrity);
        }
        let file = self.file.take().ok_or(BlobError::Unavailable)?;
        file.sync_all()?;
        drop(file);
        let destination = self.store.root.join(key_name(&self.sha256));
        if let std::collections::btree_map::Entry::Vacant(entry) =
            self.store.sizes.entry(self.sha256)
        {
            fs::rename(&self.path, destination)?;
            entry.insert(self.length);
        }
        self.store
            .grants
            .entry(self.world)
            .or_default()
            .insert(self.sha256, expires);
        Ok(BlobRef {
            world: self.world,
            key: self.sha256.to_vec().into(),
        })
    }
}
impl Drop for BlobUpload<'_> {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}

fn key_name(key: &Key) -> String {
    use std::fmt::Write;
    let mut name = String::with_capacity(64);
    for byte in key {
        let _ = write!(name, "{byte:02x}");
    }
    name
}
fn parse_key(name: &str) -> Option<Key> {
    if name.len() != 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&name[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(key)
}
fn hash_file(path: &Path, limit: u64) -> Result<(Key, u64), BlobError> {
    copy_file(path, limit, &mut std::io::sink())
}
fn copy_file(path: &Path, limit: u64, output: &mut impl Write) -> Result<(Key, u64), BlobError> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size = size.checked_add(count as u64).ok_or(BlobError::Limit)?;
        if size > limit {
            return Err(BlobError::Limit);
        }
        hash.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
    }
    Ok((hash.finalize().into(), size))
}
