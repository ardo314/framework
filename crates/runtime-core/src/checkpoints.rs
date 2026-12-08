//! Immutable checkpoint generations with validated fallback recovery.
use crate::{PersistenceError as Error, SnapshotLimits, WorldStore};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// One exclusively owned directory of versioned snapshots. Keep two valid
/// generations so an interrupted/corrupt newest file cannot erase the prior state.
#[derive(Debug)]
pub struct CheckpointStore {
    root: PathBuf,
    lock: Option<File>,
    highest: u64,
    files: BTreeSet<u64>,
    roots: BTreeMap<u64, BTreeSet<[u8; 32]>>,
    rejected: Vec<u64>,
    limits: SnapshotLimits,
}
impl CheckpointStore {
    /// Opens a private directory and checks every recognized generation before use.
    /// A process crash leaves `.lock`; the host must establish exclusive ownership
    /// and remove that stale lock before reopening. Unknown files are preserved.
    /// Unsupported versions fail explicitly rather than silently reverting formats.
    pub fn open(path: impl AsRef<Path>, limits: SnapshotLimits) -> Result<Self, Error> {
        fs::create_dir_all(path.as_ref())?;
        let root = fs::canonicalize(path)?;
        let lock = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join(".lock"))
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(Error::Busy),
            Err(e) => return Err(e.into()),
        };
        let mut store = Self {
            root,
            lock: Some(lock),
            highest: 0,
            files: BTreeSet::new(),
            roots: BTreeMap::new(),
            rejected: Vec::new(),
            limits,
        };
        for entry in fs::read_dir(&store.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if entry.file_type()?.is_symlink() {
                return Err(Error::Integrity);
            }
            if let Some(generation) = number(name, ".tmp") {
                store.highest = store.highest.max(generation);
                fs::remove_file(entry.path())?;
            } else if let Some(generation) = number(name, ".bin") {
                if !entry.file_type()?.is_file() {
                    return Err(Error::Integrity);
                }
                store.highest = store.highest.max(generation);
                store.files.insert(generation);
                if store.files.len() > 1024 {
                    return Err(Error::Limit);
                }
            }
        }
        for generation in store.files.iter().rev() {
            match store.read(*generation) {
                Ok(worlds) => {
                    store.roots.insert(*generation, worlds.blob_keys()?);
                }
                Err(Error::Version) => return Err(Error::Version),
                Err(Error::Io(e)) => return Err(Error::Io(e)),
                Err(Error::Limit) => return Err(Error::Limit),
                Err(_) => store.rejected.push(*generation),
            }
        }
        if !store.files.is_empty() && store.roots.is_empty() {
            return Err(Error::Integrity);
        }
        Ok(store)
    }

    /// Restores the newest fully validated generation, or None for a new directory.
    /// Execution-local world identities are fresh. Inspect `rejected_generations`
    /// and `generation` to detect fallback and its possible loss of recent changes.
    pub fn recover(&self) -> Result<Option<WorldStore>, Error> {
        self.generation()
            .map(|generation| self.read(generation))
            .transpose()
    }
    pub fn generation(&self) -> Option<u64> {
        self.roots
            .last_key_value()
            .map(|(generation, _)| *generation)
    }
    pub fn rejected_generations(&self) -> &[u64] {
        &self.rejected
    }
    /// All valid retained generations are roots, including the fallback generation.
    pub fn blob_keys(&self) -> BTreeSet<[u8; 32]> {
        self.roots
            .values()
            .flat_map(|keys| keys.iter().copied())
            .collect()
    }
    pub fn limits(&self) -> SnapshotLimits {
        self.limits
    }

    /// Checks the entire snapshot before creating a file, syncs its data, then
    /// renames to a new generation (never replaces the previous checkpoint).
    /// Unix also syncs the directory. All platforms support process-crash recovery;
    /// a universal power-loss guarantee is not claimed for filesystems/devices.
    /// After ANY result, callers must refresh blob retention from `blob_keys`:
    /// publication can succeed before a later directory-sync/prune operation fails.
    pub fn save(&mut self, snapshot: &[u8]) -> Result<u64, Error> {
        let restored = WorldStore::from_snapshot(snapshot, self.limits)?;
        let keys = restored.blob_keys()?;
        let generation = self.highest.checked_add(1).ok_or(Error::Limit)?;
        self.highest = generation;
        let staging = self.root.join(name(generation, ".tmp"));
        let destination = self.root.join(name(generation, ".bin"));
        let result = (|| {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&staging)?;
            file.write_all(snapshot)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&staging, &destination)?;
            self.files.insert(generation);
            self.roots.insert(generation, keys);
            sync_directory(&self.root)?;
            // Delete only recognized generations, keeping the newest two valid ones.
            let keep: BTreeSet<_> = self.roots.keys().rev().take(2).copied().collect();
            let remove: Vec<_> = self
                .files
                .iter()
                .filter(|id| !keep.contains(id))
                .copied()
                .collect();
            for id in remove {
                fs::remove_file(self.root.join(name(id, ".bin")))?;
                self.files.remove(&id);
                // Directory sync precedes releasing fallback content roots.
                sync_directory(&self.root)?;
                self.roots.remove(&id);
                self.rejected.retain(|rejected| *rejected != id);
            }
            Ok(generation)
        })();
        let _ = fs::remove_file(staging);
        result
    }
    fn read(&self, generation: u64) -> Result<WorldStore, Error> {
        let file = File::open(self.root.join(name(generation, ".bin")))?;
        let length = file.metadata()?.len();
        if length > self.limits.max_bytes as u64 {
            return Err(Error::Limit);
        }
        let mut bytes = Vec::new();
        file.take((self.limits.max_bytes as u64).saturating_add(1))
            .read_to_end(&mut bytes)?;
        WorldStore::from_snapshot(&bytes, self.limits)
    }
}
impl Drop for CheckpointStore {
    fn drop(&mut self) {
        drop(self.lock.take());
        let _ = fs::remove_file(self.root.join(".lock"));
    }
}
fn name(generation: u64, suffix: &str) -> String {
    format!("checkpoint-{generation:020}{suffix}")
}
fn number(name: &str, suffix: &str) -> Option<u64> {
    let digits = name.strip_prefix("checkpoint-")?.strip_suffix(suffix)?;
    if digits.len() != 20 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|n| *n != 0)
}
#[cfg(unix)]
fn sync_directory(path: &Path) -> Result<(), std::io::Error> {
    File::open(path)?.sync_all()
}
#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> Result<(), std::io::Error> {
    Ok(())
}
