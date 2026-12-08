//! Opt-in periodic snapshots. Mutation replies continue to acknowledge memory only.
#![doc = include_str!("../../../docs/persistence.md")]
use crate::state::Host;
use framework_runtime_core::{BlobError, CheckpointStore, PersistenceError};
use std::{
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, SystemTime},
};
use tokio::{sync::watch, task::JoinHandle};

/// Observable progress; errors never replace the last successful checkpoint.
#[derive(Debug, Clone, Default)]
pub struct PersistenceStatus {
    pub generation: Option<u64>,
    pub completed_at: Option<SystemTime>,
    pub last_error: Option<String>,
}
struct Lease(Arc<Host>);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.persistence_active.store(false, Ordering::Release);
    }
}

/// Keep this controller alive while periodic persistence is desired. Dropping it
/// stops scheduling; an already admitted blocking write is allowed to finish.
/// Neither drop nor Server::shutdown implicitly promises a final checkpoint.
pub struct PersistenceTask {
    progress: watch::Sender<PersistenceStatus>,
    lease: Arc<Lease>,
    checkpoints: Arc<Mutex<CheckpointStore>>,
    status: watch::Receiver<PersistenceStatus>,
    stop: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}
impl PersistenceTask {
    /// Captures and flushes now, independently of the periodic timer.
    pub async fn checkpoint_now(&self) -> Result<u64, PersistenceError> {
        let result = checkpoint(self.lease.clone(), self.checkpoints.clone()).await;
        update(&self.progress, &result);
        result
    }
    pub fn status(&self) -> watch::Receiver<PersistenceStatus> {
        self.status.clone()
    }
    /// Stops and waits for any admitted background checkpoint to finish.
    pub async fn stop(mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}
impl Drop for PersistenceTask {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

pub(crate) fn start(
    host: Arc<Host>,
    checkpoints: CheckpointStore,
    interval: Duration,
) -> Result<PersistenceTask, PersistenceError> {
    let runtime =
        tokio::runtime::Handle::try_current().map_err(|_| PersistenceError::Configuration)?;
    if host.closing.load(Ordering::Acquire)
        || interval.is_zero()
        || tokio::time::Instant::now().checked_add(interval).is_none()
    {
        return Err(PersistenceError::Configuration);
    }
    if host
        .persistence_active
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(PersistenceError::Busy);
    }
    let lease = Arc::new(Lease(host.clone()));
    {
        let roots = checkpoints.blob_keys();
        if let Some(blobs) = &host.blobs {
            blobs
                .try_lock()
                .map_err(|_| PersistenceError::Busy)?
                .set_checkpoint_roots(roots)?;
        } else if !roots.is_empty() {
            return Err(BlobError::Unavailable.into());
        }
    }
    let initial = PersistenceStatus {
        generation: checkpoints.generation(),
        ..Default::default()
    };
    let checkpoints = Arc::new(Mutex::new(checkpoints));
    let (progress, status) = watch::channel(initial);
    let (stop, mut stopping) = watch::channel(false);
    let mut shutdown = host.shutdown.subscribe();
    let task_lease = lease.clone();
    let task_checkpoints = checkpoints.clone();
    let task_progress = progress.clone();
    let task = runtime.spawn(async move {
        let mut timer = tokio::time::interval(interval);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = stopping.changed() => break,
                _ = shutdown.changed() => break,
                _ = timer.tick() => {
                    let outcome = checkpoint(task_lease.clone(), task_checkpoints.clone()).await;
                    update(&task_progress, &outcome);
                }
            }
        }
    });
    Ok(PersistenceTask {
        progress,
        lease,
        checkpoints,
        status,
        stop,
        task: Some(task),
    })
}

fn update(progress: &watch::Sender<PersistenceStatus>, outcome: &Result<u64, PersistenceError>) {
    progress.send_modify(|status| match outcome {
        Ok(generation) => {
            // Concurrent explicit checkpoints can finish their status update out of order.
            if status
                .generation
                .is_none_or(|current| *generation >= current)
            {
                status.generation = Some(*generation);
                status.completed_at = Some(SystemTime::now());
                status.last_error = None;
            }
        }
        Err(error) => status.last_error = Some(error.to_string()),
    });
}
async fn checkpoint(
    lease: Arc<Lease>,
    checkpoints: Arc<Mutex<CheckpointStore>>,
) -> Result<u64, PersistenceError> {
    tokio::task::spawn_blocking(move || {
        let host = &lease.0;
        let mut checkpoints = checkpoints.lock().map_err(|_| PersistenceError::Busy)?;
        // Exclude blob collection during capture/publication; never wait behind
        // network uploads while holding world access.
        let mut blobs = host
            .blobs
            .as_ref()
            .map(|blobs| blobs.try_lock().map_err(|_| PersistenceError::Busy))
            .transpose()?;
        let snapshot = {
            let state = host.state.lock().map_err(|_| PersistenceError::Busy)?;
            if let Some(blobs) = &blobs {
                blobs.validate_world_roots(&state.store)?;
            } else if !state.store.blob_keys()?.is_empty() {
                return Err(BlobError::Unavailable.into());
            }
            state.store.snapshot(checkpoints.limits())?
        }; // all world access released before disk I/O
        let result = checkpoints.save(&snapshot);
        // Refresh even on error: publication may precede a pruning/sync failure.
        if let Some(blobs) = &mut blobs {
            blobs.set_checkpoint_roots(checkpoints.blob_keys())?;
        }
        result
    })
    .await
    .map_err(|_| PersistenceError::Busy)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capability, CredentialGrant, ParticipantKind, ServerConfig};
    use framework_runtime_core::{SnapshotLimits, WorldStore};
    use std::{fs, path::PathBuf};

    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "framework-periodic-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn fixture() -> (Arc<Host>, framework_runtime_core::WorldId) {
        let mut store = WorldStore::new().unwrap();
        let id = store.create_world().unwrap();
        store.world_mut(id).unwrap().create_entity().unwrap();
        let grant = CredentialGrant::new(
            "checkpoint-test-credential-not-a-secret-0001",
            ParticipantKind::Native,
            [id],
            [Capability::Read, Capability::Write],
        )
        .unwrap();
        (
            Arc::new(Host::new(store, vec![grant], ServerConfig::default()).unwrap()),
            id,
        )
    }
    async fn progress(
        status: &mut watch::Receiver<PersistenceStatus>,
        predicate: impl Fn(&PersistenceStatus) -> bool,
    ) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if predicate(&status.borrow_and_update()) {
                    break;
                }
                status.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn periodic_checkpoints_are_observable_and_unsnapshotted_memory_is_lost_on_recovery() {
        let directory = Directory::new();
        let duplicate = Directory::new();
        let (host, id) = fixture();
        let task = start(
            host.clone(),
            CheckpointStore::open(&directory.0, SnapshotLimits::default()).unwrap(),
            Duration::from_millis(10),
        )
        .unwrap();
        assert!(matches!(
            start(
                host.clone(),
                CheckpointStore::open(&duplicate.0, SnapshotLimits::default()).unwrap(),
                Duration::from_secs(1)
            ),
            Err(PersistenceError::Busy)
        ));
        let mut status = task.status();
        progress(&mut status, |s| s.generation.is_some_and(|g| g >= 2)).await;
        assert!(status.borrow().completed_at.is_some());
        task.stop().await;
        assert!(!host.persistence_active.load(Ordering::Acquire));
        host.state
            .lock()
            .unwrap()
            .store
            .world_mut(id)
            .unwrap()
            .create_entity()
            .unwrap();
        let disk = CheckpointStore::open(&directory.0, SnapshotLimits::default()).unwrap();
        let restored = disk.recover().unwrap().unwrap();
        assert_eq!(
            restored
                .world(restored.worlds().next().unwrap())
                .unwrap()
                .entities()
                .count(),
            1
        );
        assert_eq!(
            host.state
                .lock()
                .unwrap()
                .store
                .world(id)
                .unwrap()
                .entities()
                .count(),
            2
        );
    }
    #[tokio::test]
    async fn failed_checkpoints_report_errors_without_replacing_prior_progress() {
        let directory = Directory::new();
        let (host, id) = fixture();
        let task = start(
            host.clone(),
            CheckpointStore::open(&directory.0, SnapshotLimits::default()).unwrap(),
            Duration::from_secs(3600),
        )
        .unwrap();
        let mut status = task.status();
        progress(&mut status, |s| s.generation.is_some()).await;
        let first = status.borrow().generation.unwrap();
        {
            let mut state = host.state.lock().unwrap();
            let world = state.store.world_mut(id).unwrap();
            let package = framework_schema::compile_packages(&[framework_schema::SchemaSource {
                name: "invalid-blob",
                text: "package test:missing@1.0.0; component data { bytes: blob, }",
            }])
            .unwrap();
            world.install_packages(&package).unwrap();
            let entity = world.entities().next().unwrap();
            let component = world.component_type("test:missing@1.0.0/data").unwrap();
            let value = framework_runtime_core::Value::Record(
                [(
                    "bytes".into(),
                    framework_runtime_core::Value::Blob(world.blob_reference(vec![0; 32])),
                )]
                .into(),
            );
            world.set_component(entity, &component, value).unwrap();
        }
        assert!(task.checkpoint_now().await.is_err());
        assert_eq!(status.borrow().generation, Some(first));
        assert!(status.borrow().last_error.is_some());
        task.stop().await;
        let disk = CheckpointStore::open(&directory.0, SnapshotLimits::default()).unwrap();
        assert_eq!(disk.generation(), Some(first));
    }
    #[tokio::test]
    async fn explicit_checkpoint_captures_current_state_and_updates_status() {
        let directory = Directory::new();
        let (host, id) = fixture();
        let task = start(
            host.clone(),
            CheckpointStore::open(&directory.0, SnapshotLimits::default()).unwrap(),
            Duration::from_secs(3600),
        )
        .unwrap();
        let mut status = task.status();
        progress(&mut status, |s| s.generation.is_some()).await;
        host.state
            .lock()
            .unwrap()
            .store
            .world_mut(id)
            .unwrap()
            .create_entity()
            .unwrap();
        let generation = task.checkpoint_now().await.unwrap();
        assert_eq!(status.borrow().generation, Some(generation));
        task.stop().await;
        let disk = CheckpointStore::open(&directory.0, SnapshotLimits::default()).unwrap();
        let restored = disk.recover().unwrap().unwrap();
        assert_eq!(
            restored
                .world(restored.worlds().next().unwrap())
                .unwrap()
                .entities()
                .count(),
            2
        );
    }
}
