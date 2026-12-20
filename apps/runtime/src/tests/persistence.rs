use crate::{
    EncodingLimits, EntityId, InstanceStatus, PersistenceError, SnapshotLimits, Value, WorldState,
    WorldStore,
};
use framework_schema::{SchemaSource, compile_packages};

const SCHEMA: &str = "package test:persist@1.0.0; interface api { read: func() -> u32; } behaviour worker implements api; service singleton implements api; system tick; relationship edge; component data { owner: entity-ref, content: blob, value: f64, }";
fn fixture() -> (WorldStore, crate::WorldId) {
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    let world = store.world_mut(id).unwrap();
    world
        .install_packages(
            &compile_packages(&[SchemaSource {
                name: "persist.fixture",
                text: SCHEMA,
            }])
            .unwrap(),
        )
        .unwrap();
    let deleted = world.create_entity().unwrap();
    world.delete_entity(deleted).unwrap();
    let a = world.create_entity().unwrap();
    let b = world.create_entity().unwrap();
    let retired_highest = world.create_entity().unwrap();
    world.delete_entity(retired_highest).unwrap();
    let component = world.component_type("test:persist@1.0.0/data").unwrap();
    world
        .set_component(
            a,
            &component,
            Value::Record(
                [
                    ("owner".into(), Value::EntityRef(b)),
                    (
                        "content".into(),
                        Value::Blob(world.blob_reference(vec![0x42; 32])),
                    ),
                    ("value".into(), Value::F64(f64::INFINITY)),
                ]
                .into(),
            ),
        )
        .unwrap();
    world
        .attach_behaviour(a, "test:persist@1.0.0/worker")
        .unwrap();
    world
        .declare_service("test:persist@1.0.0/singleton")
        .unwrap();
    world.declare_system("test:persist@1.0.0/tick").unwrap();
    let edge = world.relationship_type("test:persist@1.0.0/edge").unwrap();
    world.add_relationship(a, &edge, b).unwrap();
    let connection = world.connect_execution().unwrap();
    let ty = world.executable_type("test:persist@1.0.0/worker").unwrap();
    world.register_implementation(connection, &ty).unwrap();
    world.start().unwrap();
    (store, id)
}

#[test]
fn keyed_entities_are_unique_per_world_and_survive_recovery() {
    let mut store = WorldStore::new().unwrap();
    let one = store.create_world().unwrap();
    let two = store.create_world().unwrap();
    let world = store.world_mut(one).unwrap();
    let first = world.get_or_create_entity("camera:a", None).unwrap();
    assert_eq!(first, world.get_or_create_entity("camera:a", None).unwrap());
    let unkeyed = world.create_entity().unwrap();
    assert!(matches!(
        world.get_or_create_entity("camera:a", Some(unkeyed)),
        Err(crate::Error::EntityKeyConflict)
    ));
    assert_eq!(
        unkeyed,
        world
            .get_or_create_entity("camera:b", Some(unkeyed))
            .unwrap()
    );
    assert!(matches!(
        world.get_or_create_entity("camera:c", Some(unkeyed)),
        Err(crate::Error::EntityKeyConflict)
    ));
    assert!(matches!(
        world.get_or_create_entity("", None),
        Err(crate::Error::InvalidEntityKey)
    ));
    let other = store
        .world_mut(two)
        .unwrap()
        .get_or_create_entity("camera:a", None)
        .unwrap();
    assert_ne!(other, first);
    let bytes = store.snapshot(SnapshotLimits::default()).unwrap();
    let mut restored = WorldStore::from_snapshot(&bytes, SnapshotLimits::default()).unwrap();
    let restored_id = restored.worlds().next().unwrap();
    let world = restored.world_mut(restored_id).unwrap();
    let restored_first = world.get_or_create_entity("camera:a", None).unwrap();
    assert_eq!(restored_first.id(), first.id());
    assert_eq!(
        world.get_or_create_entity("camera:b", None).unwrap().id(),
        unkeyed.id()
    );
    world.delete_entity(restored_first).unwrap();
    assert_ne!(
        world.get_or_create_entity("camera:a", None).unwrap().id(),
        first.id()
    );
}

#[test]
fn exact_world_state_restores_without_plugins_and_rebinds_local_references() {
    let (store, original) = fixture();
    let bytes = store.snapshot(SnapshotLimits::default()).unwrap();
    let mut recovered = WorldStore::from_snapshot(&bytes, SnapshotLimits::default()).unwrap();
    let id = recovered.worlds().next().unwrap();
    assert_ne!(id, original);
    assert!(recovered.world(original).is_err());
    let world = recovered.world_mut(id).unwrap();
    assert_eq!(world.state(), WorldState::Inactive);
    assert_eq!(world.entities().count(), 2);
    let a = world.entity(EntityId::from_u64(2).unwrap()).unwrap();
    let b = world.entity(EntityId::from_u64(3).unwrap()).unwrap();
    let component = world.component_type("test:persist@1.0.0/data").unwrap();
    let Value::Record(fields) = world.component(a, &component).unwrap().unwrap() else {
        panic!("record expected")
    };
    assert_eq!(fields["owner"], Value::EntityRef(b));
    let Value::Blob(reference) = &fields["content"] else {
        panic!("blob expected")
    };
    assert_eq!(reference.world(), id);
    assert_eq!(fields["value"], Value::F64(f64::INFINITY));
    assert_eq!(world.behaviours(a).unwrap().count(), 1);
    let address = world
        .behaviour_reference(a, "test:persist@1.0.0/worker")
        .unwrap();
    assert_eq!(
        world.behaviour_status(&address).unwrap(),
        InstanceStatus::Unavailable
    );
    assert_eq!(world.services().count(), 1);
    assert_eq!(world.systems().count(), 1);
    assert_eq!(world.relationships().count(), 1);
    assert_eq!(world.packages().next().unwrap().source(), SCHEMA);
    assert_eq!(
        recovered.snapshot(SnapshotLimits::default()).unwrap(),
        bytes
    );
    let next = recovered.world_mut(id).unwrap().create_entity().unwrap();
    assert_eq!(next.id().to_u64(), 5);
}

#[test]
fn corrupted_truncated_versioned_and_over_limit_inputs_fail_closed() {
    let (store, _) = fixture();
    let bytes = store.snapshot(SnapshotLimits::default()).unwrap();
    for length in [0, 7, 30, 47, bytes.len() - 1] {
        assert!(WorldStore::from_snapshot(&bytes[..length], SnapshotLimits::default()).is_err());
    }
    let mut corrupt = bytes.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    assert!(matches!(
        WorldStore::from_snapshot(&corrupt, SnapshotLimits::default()),
        Err(PersistenceError::Integrity)
    ));
    corrupt = bytes.clone();
    corrupt[7] = b'2';
    assert!(matches!(
        WorldStore::from_snapshot(&corrupt, SnapshotLimits::default()),
        Err(PersistenceError::Version)
    ));
    let small = SnapshotLimits {
        max_bytes: bytes.len() - 1,
        ..Default::default()
    };
    assert!(matches!(
        store.snapshot(small),
        Err(PersistenceError::Limit)
    ));
    assert!(matches!(
        WorldStore::from_snapshot(&bytes, small),
        Err(PersistenceError::Limit)
    ));
    assert!(
        store
            .snapshot(SnapshotLimits {
                value_encoding: EncodingLimits {
                    max_bytes: 1,
                    ..Default::default()
                },
                ..Default::default()
            })
            .is_err()
    );
}

#[test]
fn multiple_worlds_and_empty_worlds_preserve_isolation_and_identifier_watermarks() {
    let (mut store, a) = fixture();
    let b = store.create_world().unwrap();
    store.world_mut(b).unwrap().create_entity().unwrap();
    let snapshot = store.snapshot(SnapshotLimits::default()).unwrap();
    let restored = WorldStore::from_snapshot(&snapshot, SnapshotLimits::default()).unwrap();
    let ids: Vec<_> = restored.worlds().collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(restored.world(ids[0]).unwrap().packages().count(), 1);
    assert_eq!(restored.world(ids[1]).unwrap().packages().count(), 0);
    assert_ne!(ids[0], a);
    assert!(
        restored
            .world(ids[0])
            .unwrap()
            .resolve_entity(restored.world(ids[1]).unwrap().entities().next().unwrap())
            .is_err()
    );
    let empty = WorldStore::new().unwrap();
    let bytes = empty.snapshot(SnapshotLimits::default()).unwrap();
    assert_eq!(
        WorldStore::from_snapshot(&bytes, SnapshotLimits::default())
            .unwrap()
            .worlds()
            .count(),
        0
    );
}

struct Directory(std::path::PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "framework-checkpoints-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn checkpoint_generations_fallback_and_version_compatibility() {
    use crate::CheckpointStore;
    use std::fs;
    let directory = Directory::new();
    let (mut worlds, id) = fixture();
    let limits = SnapshotLimits::default();
    let mut checkpoints = CheckpointStore::open(&directory.0, limits).unwrap();
    assert!(checkpoints.recover().unwrap().is_none());
    assert!(matches!(
        CheckpointStore::open(&directory.0, limits),
        Err(PersistenceError::Busy)
    ));
    assert_eq!(
        checkpoints.save(&worlds.snapshot(limits).unwrap()).unwrap(),
        1
    );
    worlds.world_mut(id).unwrap().create_entity().unwrap();
    assert_eq!(
        checkpoints.save(&worlds.snapshot(limits).unwrap()).unwrap(),
        2
    );
    worlds.world_mut(id).unwrap().create_entity().unwrap();
    assert_eq!(
        checkpoints.save(&worlds.snapshot(limits).unwrap()).unwrap(),
        3
    );
    assert!(
        !directory
            .0
            .join("checkpoint-00000000000000000001.bin")
            .exists()
    );
    drop(checkpoints);
    let newest = directory.0.join("checkpoint-00000000000000000003.bin");
    fs::write(&newest, b"interrupted").unwrap();
    let checkpoints = CheckpointStore::open(&directory.0, limits).unwrap();
    assert_eq!(checkpoints.generation(), Some(2));
    assert_eq!(checkpoints.rejected_generations(), [3]);
    let restored = checkpoints.recover().unwrap().unwrap();
    assert_eq!(
        restored
            .world(restored.worlds().next().unwrap())
            .unwrap()
            .entities()
            .count(),
        3
    );
    drop(checkpoints);
    let mut future = worlds.snapshot(limits).unwrap();
    future[7] = b'9';
    fs::write(newest, &future).unwrap();
    assert!(matches!(
        CheckpointStore::open(&directory.0, limits),
        Err(PersistenceError::Version)
    ));
}

#[test]
fn checkpoint_pins_protect_prior_blob_roots_until_generation_retirement() {
    use crate::{BlobLimits, BlobStore, CheckpointStore};
    use sha2::{Digest, Sha256};
    let content = Directory::new();
    let disk = Directory::new();
    let mut worlds = WorldStore::new().unwrap();
    let id = worlds.create_world().unwrap();
    let schema = compile_packages(&[SchemaSource {
        name: "blobs",
        text: "package test:checkpoint@1.0.0; component data { bytes: blob, }",
    }])
    .unwrap();
    let world = worlds.world_mut(id).unwrap();
    world.install_packages(&schema).unwrap();
    let mut blobs = BlobStore::open(
        &content.0,
        BlobLimits {
            staging_lifetime: std::time::Duration::ZERO,
            ..Default::default()
        },
    )
    .unwrap();
    let mut upload = blobs
        .begin_upload(id, 4, Sha256::digest(b"data").into())
        .unwrap();
    upload.write_chunk(b"data").unwrap();
    let reference = upload.finish().unwrap();
    let entity = world.create_entity().unwrap();
    let component = world.component_type("test:checkpoint@1.0.0/data").unwrap();
    world
        .set_component(
            entity,
            &component,
            Value::Record([("bytes".into(), Value::Blob(reference.clone()))].into()),
        )
        .unwrap();
    let mut checkpoints = CheckpointStore::open(&disk.0, SnapshotLimits::default()).unwrap();
    blobs.validate_world_roots(&worlds).unwrap();
    checkpoints
        .save(&worlds.snapshot(SnapshotLimits::default()).unwrap())
        .unwrap();
    blobs.set_checkpoint_roots(checkpoints.blob_keys()).unwrap();
    worlds.world_mut(id).unwrap().delete_entity(entity).unwrap();
    assert_eq!(blobs.collect(&worlds).unwrap(), 0);
    assert!(blobs.length(id, &reference).is_err()); // checkpoint pins grant no read authority
    checkpoints
        .save(&worlds.snapshot(SnapshotLimits::default()).unwrap())
        .unwrap();
    blobs.set_checkpoint_roots(checkpoints.blob_keys()).unwrap();
    assert_eq!(blobs.collect(&worlds).unwrap(), 0); // fallback still needs bytes
    checkpoints
        .save(&worlds.snapshot(SnapshotLimits::default()).unwrap())
        .unwrap();
    blobs.set_checkpoint_roots(checkpoints.blob_keys()).unwrap();
    assert_eq!(blobs.collect(&worlds).unwrap(), 1);
}

#[test]
fn process_exit_during_checkpoint_write_preserves_previous_generation() {
    for phase in ["staging", "published"] {
        let directory = Directory::new();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "tests::persistence::checkpoint_crash_helper",
                "--nocapture",
            ])
            .env("FRAMEWORK_CHECKPOINT_CRASH_PATH", &directory.0)
            .env("FRAMEWORK_CHECKPOINT_CRASH_PHASE", phase)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(directory.0.join(".lock").exists());
        assert!(matches!(
            crate::CheckpointStore::open(&directory.0, SnapshotLimits::default()),
            Err(PersistenceError::Busy)
        ));
        // Child has exited; exclusive ownership is now established by the host.
        std::fs::remove_file(directory.0.join(".lock")).unwrap();
        let checkpoints =
            crate::CheckpointStore::open(&directory.0, SnapshotLimits::default()).unwrap();
        assert_eq!(checkpoints.generation(), Some(1));
        let restored = checkpoints.recover().unwrap().unwrap();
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

#[test]
#[ignore = "subprocess helper invoked by process_exit_during_checkpoint_write_preserves_previous_generation"]
fn checkpoint_crash_helper() {
    let directory =
        std::env::var_os("FRAMEWORK_CHECKPOINT_CRASH_PATH").expect("parent-provided path");
    let phase = std::env::var("FRAMEWORK_CHECKPOINT_CRASH_PHASE").unwrap();
    let (mut worlds, id) = fixture();
    let mut checkpoints =
        crate::CheckpointStore::open(&directory, SnapshotLimits::default()).unwrap();
    checkpoints
        .save(&worlds.snapshot(SnapshotLimits::default()).unwrap())
        .unwrap();
    worlds.world_mut(id).unwrap().create_entity().unwrap();
    let next = worlds.snapshot(SnapshotLimits::default()).unwrap();
    let suffix = if phase == "staging" { "tmp" } else { "bin" };
    std::fs::write(
        std::path::Path::new(&directory).join(format!("checkpoint-00000000000000000002.{suffix}")),
        &next[..next.len() / 2],
    )
    .unwrap();
    std::process::exit(0); // skips Rust destructors, leaving lock and interrupted bytes
}

#[test]
fn checksummed_but_semantically_invalid_snapshots_are_rejected() {
    use sha2::{Digest, Sha256};
    let (worlds, _) = fixture();
    let original = worlds.snapshot(SnapshotLimits::default()).unwrap();
    for case in 0..7 {
        let mut payload: serde_json::Value = serde_json::from_slice(&original[48..]).unwrap();
        let world = &mut payload["worlds"][0];
        match case {
            0 => world["packages"][0]["fingerprint"] = "sha256:wrong".into(),
            1 => {
                let entity = world["entities"][0].clone();
                world["entities"].as_array_mut().unwrap().push(entity);
            }
            2 => {
                let component = world["entities"][0]["components"][0].clone();
                world["entities"][0]["components"]
                    .as_array_mut()
                    .unwrap()
                    .push(component);
            }
            3 => world["relationships"][0][2] = 999.into(),
            4 => world["unexpected"] = true.into(),
            5 => world["entities"][0]["components"][0][1] = serde_json::json!([255]),
            6 => world["last_entity"] = 1.into(),
            _ => unreachable!(),
        }
        let payload = serde_json::to_vec(&payload).unwrap();
        let mut bytes = original[..8].to_vec();
        bytes.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        bytes.extend_from_slice(&Sha256::digest(&payload));
        bytes.extend_from_slice(&payload);
        assert!(
            WorldStore::from_snapshot(&bytes, SnapshotLimits::default()).is_err(),
            "case {case}"
        );
    }
}

#[test]
fn recovery_recompiles_exact_dependency_sources_and_checks_fingerprints() {
    let sources = [
        SchemaSource {
            name: "types",
            text: include_str!("fixtures/linked/types.framework"),
        },
        SchemaSource {
            name: "api",
            text: include_str!("fixtures/linked/api.framework"),
        },
    ];
    let packages = compile_packages(&sources).unwrap();
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    store
        .world_mut(id)
        .unwrap()
        .install_packages(&packages)
        .unwrap();
    let snapshot = store.snapshot(SnapshotLimits::default()).unwrap();
    let restored = WorldStore::from_snapshot(&snapshot, SnapshotLimits::default()).unwrap();
    let world = restored.world(restored.worlds().next().unwrap()).unwrap();
    for package in packages.packages() {
        assert_eq!(
            world
                .package(&package.schema().package)
                .unwrap()
                .fingerprint(),
            package.fingerprint()
        );
    }
    assert!(matches!(
        WorldStore::from_snapshot(
            &snapshot,
            SnapshotLimits {
                max_packages_per_world: 1,
                ..Default::default()
            }
        ),
        Err(PersistenceError::Limit)
    ));
}

#[test]
fn extreme_configured_byte_limit_does_not_overflow_recovery_reads() {
    let directory = Directory::new();
    let mut checkpoints = crate::CheckpointStore::open(
        &directory.0,
        SnapshotLimits {
            max_bytes: usize::MAX,
            ..Default::default()
        },
    )
    .unwrap();
    let worlds = WorldStore::new().unwrap();
    checkpoints
        .save(&worlds.snapshot(SnapshotLimits::default()).unwrap())
        .unwrap();
    assert_eq!(checkpoints.recover().unwrap().unwrap().worlds().count(), 0);
}

#[test]
fn fallback_recovery_can_restore_blob_access_after_live_reference_removal_and_collection() {
    use crate::{BlobLimits, BlobStore, CheckpointStore};
    use sha2::{Digest, Sha256};
    let content = Directory::new();
    let disk = Directory::new();
    let limits = SnapshotLimits::default();
    let mut worlds = WorldStore::new().unwrap();
    let id = worlds.create_world().unwrap();
    let schema = compile_packages(&[SchemaSource {
        name: "blobs",
        text: "package test:recovered@1.0.0; component data { bytes: blob, }",
    }])
    .unwrap();
    let world = worlds.world_mut(id).unwrap();
    world.install_packages(&schema).unwrap();
    let mut blobs = BlobStore::open(
        &content.0,
        BlobLimits {
            staging_lifetime: std::time::Duration::ZERO,
            ..Default::default()
        },
    )
    .unwrap();
    let mut upload = blobs
        .begin_upload(id, 7, Sha256::digest(b"durable").into())
        .unwrap();
    upload.write_chunk(b"durable").unwrap();
    let reference = upload.finish().unwrap();
    let entity = world.create_entity().unwrap();
    let component = world.component_type("test:recovered@1.0.0/data").unwrap();
    world
        .set_component(
            entity,
            &component,
            Value::Record([("bytes".into(), Value::Blob(reference))].into()),
        )
        .unwrap();
    let mut checkpoints = CheckpointStore::open(&disk.0, limits).unwrap();
    blobs.validate_world_roots(&worlds).unwrap();
    checkpoints.save(&worlds.snapshot(limits).unwrap()).unwrap();
    blobs.set_checkpoint_roots(checkpoints.blob_keys()).unwrap();
    worlds.world_mut(id).unwrap().delete_entity(entity).unwrap();
    checkpoints.save(&worlds.snapshot(limits).unwrap()).unwrap();
    blobs.set_checkpoint_roots(checkpoints.blob_keys()).unwrap();
    assert_eq!(blobs.collect(&worlds).unwrap(), 0);
    drop(blobs);
    drop(checkpoints);
    std::fs::write(
        disk.0.join("checkpoint-00000000000000000002.bin"),
        b"incomplete",
    )
    .unwrap();
    let checkpoints = CheckpointStore::open(&disk.0, limits).unwrap();
    assert_eq!(checkpoints.generation(), Some(1));
    let restored = checkpoints.recover().unwrap().unwrap();
    let world = restored.world(restored.worlds().next().unwrap()).unwrap();
    let mut blobs = BlobStore::open(&content.0, BlobLimits::default()).unwrap();
    blobs.set_checkpoint_roots(checkpoints.blob_keys()).unwrap();
    blobs.restore_world(world).unwrap();
    let entity = world.entities().next().unwrap();
    let component = world.component_type("test:recovered@1.0.0/data").unwrap();
    let Value::Record(fields) = world.component(entity, &component).unwrap().unwrap() else {
        panic!("record expected")
    };
    let Value::Blob(reference) = &fields["bytes"] else {
        panic!("blob expected")
    };
    let mut buffer = [0; 7];
    assert_eq!(
        blobs
            .read_range(world.id(), reference, 0, &mut buffer)
            .unwrap(),
        7
    );
    assert_eq!(&buffer, b"durable");
}
