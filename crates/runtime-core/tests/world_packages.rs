use framework_runtime_core::{
    BlobLimits, BlobStore, EntityId, InstanceStatus, PreparedWorld, Value, WorldId,
    WorldPackageLimits, WorldState, WorldStore,
};
use framework_schema::{SchemaSource, compile_packages};
use sha2::{Digest, Sha256};
use std::{fs, io::Cursor, path::PathBuf, time::Duration};

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "framework-world-package-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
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
const PREFIX: &str = "test:portable@1.0.0";
const SCHEMA: &str = "package test:portable@1.0.0; interface api { use demo:types/values@1.0.0.{reading}; read: func() -> reading; } behaviour worker implements api; service singleton implements api; system tick; relationship link; component data { peer: entity-ref, content: blob, worker: behaviour-ref<api>, service: service-ref<api>, count: u64, }";
fn setup(path: &std::path::Path) -> (WorldStore, WorldId, BlobStore, Vec<u8>) {
    let mut worlds = WorldStore::new().unwrap();
    let other = worlds.create_world().unwrap();
    let world = worlds.world_mut(other).unwrap();
    world.create_entity().unwrap();
    let id = worlds.create_world().unwrap();
    let world = worlds.world_mut(id).unwrap();
    let packages = compile_packages(&[
        SchemaSource {
            name: "portable",
            text: SCHEMA,
        },
        SchemaSource {
            name: "types",
            text: include_str!("../../../conformance/schemas/linked/types.framework"),
        },
    ])
    .unwrap();
    world.install_packages(&packages).unwrap();
    let retired = world.create_entity().unwrap();
    world.delete_entity(retired).unwrap();
    let a = world.create_entity().unwrap();
    let b = world.create_entity().unwrap();
    let retired = world.create_entity().unwrap();
    world.delete_entity(retired).unwrap();
    let mut blobs = BlobStore::open(
        path,
        BlobLimits {
            staging_lifetime: Duration::ZERO,
            ..Default::default()
        },
    )
    .unwrap();
    let bytes: Vec<_> = (0..4 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let mut upload = blobs
        .begin_upload(id, bytes.len() as u64, Sha256::digest(&bytes).into())
        .unwrap();
    for chunk in bytes.chunks(64 * 1024) {
        upload.write_chunk(chunk).unwrap();
    }
    let reference = upload.finish().unwrap();
    let worker = world
        .attach_behaviour(b, &format!("{PREFIX}/worker"))
        .unwrap();
    let service = world
        .declare_service(&format!("{PREFIX}/singleton"))
        .unwrap();
    world.declare_system(&format!("{PREFIX}/tick")).unwrap();
    let component = world.component_type(&format!("{PREFIX}/data")).unwrap();
    world
        .set_component(
            a,
            &component,
            Value::Record(
                [
                    ("peer".into(), Value::EntityRef(b)),
                    ("content".into(), Value::Blob(reference)),
                    ("worker".into(), Value::BehaviourRef(worker)),
                    ("service".into(), Value::ServiceRef(service)),
                    ("count".into(), Value::U64(7)),
                ]
                .into(),
            ),
        )
        .unwrap();
    let edge = world.relationship_type(&format!("{PREFIX}/link")).unwrap();
    world.add_relationship(a, &edge, b).unwrap();
    let execution = world.connect_execution().unwrap();
    let ty = world.executable_type(&format!("{PREFIX}/worker")).unwrap();
    world.register_implementation(execution, &ty).unwrap();
    world.start().unwrap();
    (worlds, id, blobs, bytes)
}
fn assert_world(worlds: &WorldStore, id: WorldId, blobs: &BlobStore, bytes: &[u8]) {
    let world = worlds.world(id).unwrap();
    assert_eq!(world.state(), WorldState::Inactive);
    assert_eq!(world.entities().count(), 2);
    assert_eq!(world.packages().count(), 2);
    let a = world.entity(EntityId::from_u64(2).unwrap()).unwrap();
    let b = world.entity(EntityId::from_u64(3).unwrap()).unwrap();
    let component = world.component_type(&format!("{PREFIX}/data")).unwrap();
    let Value::Record(data) = world.component(a, &component).unwrap().unwrap() else {
        panic!("record expected")
    };
    assert_eq!(data["peer"], Value::EntityRef(b));
    assert_eq!(data["count"], Value::U64(7));
    let Value::BehaviourRef(worker) = &data["worker"] else {
        panic!("behaviour expected")
    };
    assert_eq!(worker.entity(), b);
    assert_eq!(
        world.behaviour_status(worker).unwrap(),
        InstanceStatus::Unavailable
    );
    let Value::ServiceRef(service) = &data["service"] else {
        panic!("service expected")
    };
    assert_eq!(service.world(), id);
    assert_eq!(
        world.service_status(service).unwrap(),
        InstanceStatus::Unavailable
    );
    assert_eq!(world.systems().count(), 1);
    let edge = world.relationships().next().unwrap();
    assert_eq!((edge.source(), edge.target()), (a, b));
    let Value::Blob(reference) = &data["content"] else {
        panic!("blob expected")
    };
    assert_eq!(reference.world(), id);
    assert_eq!(blobs.length(id, reference).unwrap(), bytes.len() as u64);
    let mut buffer = [0; 5000];
    for offset in [0, 65000, bytes.len() - 1000] {
        let count = blobs
            .read_range(id, reference, offset as u64, &mut buffer)
            .unwrap();
        assert_eq!(&buffer[..count], &bytes[offset..offset + count]);
    }
}

#[test]
fn full_package_moves_only_selected_world_between_stores_without_original_plugins() {
    let source = Directory::new();
    let destination = Directory::new();
    let (worlds, id, blobs, bytes) = setup(&source.0);
    let export = worlds
        .prepare_world_export(id, Some(&blobs), WorldPackageLimits::default())
        .unwrap();
    let mut package = Vec::new();
    export.write_to(&mut package).unwrap();
    drop(export);
    let mut target = WorldStore::new().unwrap();
    let existing = target.create_world().unwrap();
    target.world_mut(existing).unwrap().create_entity().unwrap();
    let before = target.snapshot(Default::default()).unwrap();
    let mut content = BlobStore::open(&destination.0, BlobLimits::default()).unwrap();
    let prepared = PreparedWorld::read_from(
        &mut Cursor::new(&package),
        Some(&mut content),
        WorldPackageLimits::default(),
    )
    .unwrap();
    assert_eq!(target.snapshot(Default::default()).unwrap(), before);
    let restored = prepared.restore(&mut target, Some(&mut content)).unwrap();
    assert_ne!(restored, id);
    assert_ne!(restored, existing);
    assert_eq!(target.worlds().count(), 2);
    assert_eq!(target.world(existing).unwrap().entities().count(), 1);
    assert_world(&target, restored, &content, &bytes);
    assert_eq!(worlds.world(id).unwrap().state(), WorldState::Running);
    let original = worlds
        .world(id)
        .unwrap()
        .entity(EntityId::from_u64(2).unwrap())
        .unwrap();
    assert!(
        target
            .world(restored)
            .unwrap()
            .resolve_entity(original)
            .is_err()
    );
    assert_eq!(
        target
            .world_mut(restored)
            .unwrap()
            .create_entity()
            .unwrap()
            .id()
            .to_u64(),
        5
    );
}

#[test]
fn same_store_clone_shares_bytes_and_has_independent_mutable_state() {
    let directory = Directory::new();
    let (mut worlds, id, mut blobs, bytes) = setup(&directory.0);
    let files = fs::read_dir(&directory.0).unwrap().count();
    let cloned = worlds
        .clone_world(id, Some(&mut blobs), WorldPackageLimits::default())
        .unwrap();
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), files);
    assert_world(&worlds, cloned, &blobs, &bytes);
    let source_entity = worlds
        .world(id)
        .unwrap()
        .entity(EntityId::from_u64(2).unwrap())
        .unwrap();
    let world = worlds.world_mut(id).unwrap();
    let component = world.component_type(&format!("{PREFIX}/data")).unwrap();
    world.remove_component(source_entity, &component).unwrap();
    assert_eq!(blobs.collect(&worlds).unwrap(), 0);
    assert_world(&worlds, cloned, &blobs, &bytes);
    let entity = worlds
        .world(cloned)
        .unwrap()
        .entity(EntityId::from_u64(2).unwrap())
        .unwrap();
    worlds
        .world_mut(cloned)
        .unwrap()
        .delete_entity(entity)
        .unwrap();
    assert_eq!(blobs.collect(&worlds).unwrap(), 1);
}

#[test]
fn exports_pin_captured_bytes_after_live_edits_and_retain_directory_ownership() {
    let directory = Directory::new();
    let (mut worlds, id, mut blobs, _) = setup(&directory.0);
    let export = worlds
        .prepare_world_export(id, Some(&blobs), WorldPackageLimits::default())
        .unwrap();
    let world = worlds.world_mut(id).unwrap();
    let entity = world.entity(EntityId::from_u64(2).unwrap()).unwrap();
    let component = world.component_type(&format!("{PREFIX}/data")).unwrap();
    world.remove_component(entity, &component).unwrap();
    assert_eq!(blobs.collect(&worlds).unwrap(), 0);
    drop(blobs);
    assert!(BlobStore::open(&directory.0, BlobLimits::default()).is_err());
    let mut package = Vec::new();
    export.write_to(&mut package).unwrap();
    drop(export);
    let mut blobs = BlobStore::open(&directory.0, BlobLimits::default()).unwrap();
    assert_eq!(blobs.collect(&worlds).unwrap(), 1);
}

#[test]
fn malformed_incomplete_and_trailing_content_never_publishes_or_leaks_world_grants() {
    let source = Directory::new();
    let destination = Directory::new();
    let (worlds, id, blobs, bytes) = setup(&source.0);
    let export = worlds
        .prepare_world_export(id, Some(&blobs), WorldPackageLimits::default())
        .unwrap();
    let mut package = Vec::new();
    export.write_to(&mut package).unwrap();
    let mut target = WorldStore::new().unwrap();
    let existing = target.create_world().unwrap();
    let before = target.snapshot(Default::default()).unwrap();
    let mut content = BlobStore::open(&destination.0, BlobLimits::default()).unwrap();
    let mut variants = vec![
        package[..7].to_vec(),
        package[..47].to_vec(),
        package[..package.len() - 1].to_vec(),
    ];
    let mut wrong = package.clone();
    *wrong.last_mut().unwrap() ^= 1;
    variants.push(wrong);
    let mut wrong = package.clone();
    wrong[48] ^= 1;
    variants.push(wrong);
    let mut wrong = package.clone();
    wrong.push(0);
    variants.push(wrong);
    for wrong in variants {
        assert!(
            PreparedWorld::read_from(
                &mut Cursor::new(wrong),
                Some(&mut content),
                WorldPackageLimits::default()
            )
            .is_err()
        );
        assert_eq!(target.snapshot(Default::default()).unwrap(), before);
        let reference = target
            .world(existing)
            .unwrap()
            .blob_reference(Vec::from(<[u8; 32]>::from(Sha256::digest(&bytes))));
        assert!(content.length(existing, &reference).is_err());
        // Failed preparation leaves no foreign temporary-world grants blocking collection.
        content.collect(&target).unwrap();
    }
}
fn change_manifest(package: &[u8], change: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    let size = u64::from_be_bytes(package[8..16].try_into().unwrap()) as usize;
    let mut manifest: serde_json::Value = serde_json::from_slice(&package[48..48 + size]).unwrap();
    change(&mut manifest);
    let manifest = serde_json::to_vec(&manifest).unwrap();
    let mut result = package[..8].to_vec();
    result.extend_from_slice(&(manifest.len() as u64).to_be_bytes());
    result.extend_from_slice(&Sha256::digest(&manifest));
    result.extend_from_slice(&manifest);
    result.extend_from_slice(&package[48 + size..]);
    result
}
#[test]
fn manifest_artifact_set_version_and_resource_limits_are_validated_before_import() {
    let source = Directory::new();
    let destination = Directory::new();
    let (worlds, id, blobs, _) = setup(&source.0);
    let mut package = Vec::new();
    worlds
        .prepare_world_export(id, Some(&blobs), Default::default())
        .unwrap()
        .write_to(&mut package)
        .unwrap();
    let mut content = BlobStore::open(&destination.0, Default::default()).unwrap();
    for case in 0..5 {
        let wrong = change_manifest(&package, |manifest| match case {
            0 => manifest["blobs"] = serde_json::json!([]),
            1 => {
                let object = manifest["blobs"][0].clone();
                manifest["blobs"].as_array_mut().unwrap().push(object);
            }
            2 => manifest["blobs"][0]["length"] = u64::MAX.into(),
            3 => manifest["format"] = "framework-world-package-v999".into(),
            4 => manifest["path"] = "../../outside".into(),
            _ => unreachable!(),
        });
        assert!(
            PreparedWorld::read_from(
                &mut Cursor::new(wrong),
                Some(&mut content),
                Default::default()
            )
            .is_err(),
            "case {case}"
        );
    }
    let small = WorldPackageLimits {
        max_manifest_bytes: 1,
        ..Default::default()
    };
    assert!(
        PreparedWorld::read_from(&mut Cursor::new(&package), Some(&mut content), small).is_err()
    );
    let no_blobs = WorldPackageLimits {
        max_blobs: 0,
        ..Default::default()
    };
    assert!(
        worlds
            .prepare_world_export(id, Some(&blobs), no_blobs)
            .is_err()
    );
    assert!(
        PreparedWorld::read_from(&mut Cursor::new(package), Some(&mut content), no_blobs).is_err()
    );
    assert_eq!(fs::read_dir(&destination.0).unwrap().count(), 1);
}

#[test]
fn prepared_content_is_pinned_and_cannot_be_committed_against_another_blob_store() {
    let source = Directory::new();
    let destination = Directory::new();
    let other = Directory::new();
    let (worlds, id, blobs, _) = setup(&source.0);
    let mut package = Vec::new();
    worlds
        .prepare_world_export(id, Some(&blobs), Default::default())
        .unwrap()
        .write_to(&mut package)
        .unwrap();
    let mut target = WorldStore::new().unwrap();
    let existing = target.create_world().unwrap();
    let mut content = BlobStore::open(&destination.0, Default::default()).unwrap();
    let mut wrong_content = BlobStore::open(&other.0, Default::default()).unwrap();
    let prepared = PreparedWorld::read_from(
        &mut Cursor::new(package),
        Some(&mut content),
        Default::default(),
    )
    .unwrap();
    assert_eq!(content.collect(&target).unwrap(), 0);
    assert!(
        prepared
            .restore(&mut target, Some(&mut wrong_content))
            .is_err()
    );
    assert_eq!(target.worlds().collect::<Vec<_>>(), [existing]);
    assert_eq!(content.collect(&target).unwrap(), 1);
}

#[test]
fn empty_content_worlds_need_no_blob_store_and_short_reads_are_supported() {
    let mut source = WorldStore::new().unwrap();
    let id = source.create_world().unwrap();
    source.world_mut(id).unwrap().create_entity().unwrap();
    let mut bytes = Vec::new();
    source
        .prepare_world_export(id, None, Default::default())
        .unwrap()
        .write_to(&mut bytes)
        .unwrap();
    struct Short<R>(R);
    impl<R: std::io::Read> std::io::Read for Short<R> {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let count = out.len().min(7);
            self.0.read(&mut out[..count])
        }
    }
    let prepared =
        PreparedWorld::read_from(&mut Short(Cursor::new(bytes)), None, Default::default()).unwrap();
    let mut target = WorldStore::new().unwrap();
    let restored = prepared.restore(&mut target, None).unwrap();
    assert_ne!(restored, id);
    assert_eq!(target.world(restored).unwrap().entities().count(), 1);
}

#[test]
fn source_retirement_is_explicit_and_requires_inactive_disconnected_execution() {
    let directory = Directory::new();
    let (mut worlds, id, mut blobs, _) = setup(&directory.0);
    let export = worlds
        .prepare_world_export(id, Some(&blobs), Default::default())
        .unwrap();
    assert!(worlds.retire_world(id, Some(&mut blobs)).is_err());
    let world = worlds.world_mut(id).unwrap();
    world.stop().unwrap();
    assert!(worlds.retire_world(id, Some(&mut blobs)).is_err());
    let world = worlds.world_mut(id).unwrap();
    let ty = world.executable_type(&format!("{PREFIX}/worker")).unwrap();
    let connection = world.implementation_owner(&ty).unwrap().unwrap();
    world.disconnect_execution(connection).unwrap();
    worlds.retire_world(id, Some(&mut blobs)).unwrap();
    assert!(worlds.world(id).is_err());
    assert_eq!(blobs.collect(&worlds).unwrap(), 0);
    let mut package = Vec::new();
    export.write_to(&mut package).unwrap();
    drop(export);
    assert_eq!(blobs.collect(&worlds).unwrap(), 1);
}

#[test]
fn final_grant_quota_failure_leaves_destination_worlds_and_grants_unchanged() {
    let source = Directory::new();
    let destination = Directory::new();
    let (mut worlds, id, mut blobs, _) = setup(&source.0);
    let mut upload = blobs
        .begin_upload(id, 1, Sha256::digest(b"x").into())
        .unwrap();
    upload.write_chunk(b"x").unwrap();
    let second = upload.finish().unwrap();
    let world = worlds.world_mut(id).unwrap();
    world
        .install_packages(
            &compile_packages(&[SchemaSource {
                name: "extra",
                text: "package test:extra@1.0.0; component data { content: blob, }",
            }])
            .unwrap(),
        )
        .unwrap();
    let entity = world.entities().next().unwrap();
    let ty = world.component_type("test:extra@1.0.0/data").unwrap();
    world
        .set_component(
            entity,
            &ty,
            Value::Record([("content".into(), Value::Blob(second))].into()),
        )
        .unwrap();
    let mut package = Vec::new();
    worlds
        .prepare_world_export(id, Some(&blobs), Default::default())
        .unwrap()
        .write_to(&mut package)
        .unwrap();
    let mut target = WorldStore::new().unwrap();
    target.create_world().unwrap();
    let before = target.snapshot(Default::default()).unwrap();
    let mut content = BlobStore::open(
        &destination.0,
        BlobLimits {
            max_grants: 1,
            ..Default::default()
        },
    )
    .unwrap();
    let prepared = PreparedWorld::read_from(
        &mut Cursor::new(package),
        Some(&mut content),
        Default::default(),
    )
    .unwrap();
    assert!(prepared.restore(&mut target, Some(&mut content)).is_err());
    assert_eq!(target.snapshot(Default::default()).unwrap(), before);
    assert_eq!(content.collect(&target).unwrap(), 2);
}

#[test]
fn storing_a_foreign_digest_cannot_export_or_clone_another_worlds_content() {
    let source = Directory::new();
    let (mut worlds, id, mut blobs, bytes) = setup(&source.0);
    let other = worlds.worlds().find(|world| *world != id).unwrap();
    let world = worlds.world_mut(other).unwrap();
    world
        .install_packages(
            &compile_packages(&[SchemaSource {
                name: "forged",
                text: "package test:forged@1.0.0; component data { content: blob, }",
            }])
            .unwrap(),
        )
        .unwrap();
    let entity = world.entities().next().unwrap();
    let ty = world.component_type("test:forged@1.0.0/data").unwrap();
    world
        .set_component(
            entity,
            &ty,
            Value::Record(
                [(
                    "content".into(),
                    Value::Blob(
                        world.blob_reference(Vec::from(<[u8; 32]>::from(Sha256::digest(&bytes)))),
                    ),
                )]
                .into(),
            ),
        )
        .unwrap();
    let before = worlds.snapshot(Default::default()).unwrap();
    assert!(
        worlds
            .prepare_world_export(other, Some(&blobs), Default::default())
            .is_err()
    );
    assert!(
        worlds
            .clone_world(other, Some(&mut blobs), Default::default())
            .is_err()
    );
    assert_eq!(worlds.snapshot(Default::default()).unwrap(), before);
}

#[test]
fn source_content_is_reverified_during_export_and_missing_files_are_reported() {
    let source = Directory::new();
    let (worlds, id, blobs, _) = setup(&source.0);
    let export = worlds
        .prepare_world_export(id, Some(&blobs), Default::default())
        .unwrap();
    let object = fs::read_dir(&source.0)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.file_name().unwrap().len() == 64)
        .unwrap();
    fs::write(&object, b"corrupt").unwrap();
    assert!(export.write_to(&mut std::io::sink()).is_err());
    fs::remove_file(object).unwrap();
    assert!(export.write_to(&mut std::io::sink()).is_err());
}
