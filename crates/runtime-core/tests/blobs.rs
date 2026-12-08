use framework_runtime_core::{BlobError, BlobLimits, BlobStore, Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf, time::Duration};

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "framework-blobs-{}-{}",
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
fn limits() -> BlobLimits {
    BlobLimits {
        max_blob_bytes: 32 * 1024 * 1024,
        max_store_bytes: 64 * 1024 * 1024,
        staging_lifetime: Duration::ZERO,
        ..Default::default()
    }
}
fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
fn upload(
    blobs: &mut BlobStore,
    world: &framework_runtime_core::World,
    bytes: &[u8],
) -> framework_runtime_core::BlobRef {
    let mut upload = blobs
        .begin_upload(world.id(), bytes.len() as u64, digest(bytes))
        .unwrap();
    for chunk in bytes.chunks(64 * 1024) {
        upload.write_chunk(chunk).unwrap();
    }
    upload.finish().unwrap()
}
fn attach(
    world: &mut framework_runtime_core::World,
    reference: framework_runtime_core::BlobRef,
) -> framework_runtime_core::EntityHandle {
    let package = compile_packages(&[SchemaSource {
        name: "blob.fixture",
        text: "package test:blobs@1.0.0; component asset { content: option<list<blob>>, }",
    }])
    .unwrap();
    world.install_packages(&package).unwrap();
    let component = world.component_type("test:blobs@1.0.0/asset").unwrap();
    let entity = world.create_entity().unwrap();
    world
        .set_component(
            entity,
            &component,
            Value::Record(
                [(
                    "content".into(),
                    Value::Option(Some(Box::new(Value::List(vec![Value::Blob(reference)])))),
                )]
                .into(),
            ),
        )
        .unwrap();
    entity
}

#[test]
fn large_incremental_content_ranges_deduplication_isolation_and_clone_retention() {
    let directory = Directory::new();
    let mut blobs = BlobStore::open(&directory.0, limits()).unwrap();
    let mut worlds = WorldStore::new().unwrap();
    let a = worlds.create_world().unwrap();
    let b = worlds.create_world().unwrap();
    let bytes: Vec<_> = (0..20 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let reference = upload(&mut blobs, worlds.world(a).unwrap(), &bytes);
    assert_eq!(reference.key(), digest(&bytes));
    let duplicate = upload(&mut blobs, worlds.world(a).unwrap(), &bytes);
    assert_eq!(reference, duplicate);
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 2); // object and lock
    let rebound = worlds
        .world(b)
        .unwrap()
        .blob_reference(reference.key().to_vec());
    assert!(matches!(
        blobs.length(b, &reference),
        Err(BlobError::Unavailable)
    ));
    assert!(matches!(
        blobs.length(b, &rebound),
        Err(BlobError::Unavailable)
    ));
    let mut buffer = [0; 4096];
    for offset in [0, 63_000, bytes.len() - 1500, bytes.len()] {
        let count = blobs
            .read_range(a, &reference, offset as u64, &mut buffer)
            .unwrap();
        assert_eq!(&buffer[..count], &bytes[offset..offset + count]);
    }
    assert!(matches!(
        blobs.read_range(a, &reference, bytes.len() as u64 + 1, &mut buffer),
        Err(BlobError::Range)
    ));
    let original = attach(worlds.world_mut(a).unwrap(), reference.clone());
    let forged = attach(worlds.world_mut(b).unwrap(), rebound.clone());
    assert_eq!(blobs.collect(&worlds).unwrap(), 0);
    assert!(matches!(
        blobs.length(b, &rebound),
        Err(BlobError::Unavailable)
    ));
    worlds.world_mut(b).unwrap().delete_entity(forged).unwrap();
    let shared = blobs.share(a, b, &reference).unwrap();
    let cloned = attach(worlds.world_mut(b).unwrap(), shared.clone());
    assert_eq!(blobs.collect(&worlds).unwrap(), 0);
    worlds
        .world_mut(a)
        .unwrap()
        .delete_entity(original)
        .unwrap();
    assert_eq!(blobs.collect(&worlds).unwrap(), 0);
    assert!(matches!(
        blobs.length(a, &reference),
        Err(BlobError::Unavailable)
    ));
    assert_eq!(blobs.length(b, &shared).unwrap(), bytes.len() as u64);
    worlds.world_mut(b).unwrap().delete_entity(cloned).unwrap();
    assert_eq!(blobs.collect(&worlds).unwrap(), 1);
    assert!(matches!(
        blobs.length(b, &shared),
        Err(BlobError::Unavailable)
    ));
}

#[test]
fn interrupted_invalid_and_over_limit_uploads_never_publish() {
    let directory = Directory::new();
    let mut blobs = BlobStore::open(&directory.0, limits()).unwrap();
    let mut worlds = WorldStore::new().unwrap();
    let id = worlds.create_world().unwrap();
    let world = worlds.world(id).unwrap();
    {
        let mut pending = blobs.begin_upload(world.id(), 4, digest(b"test")).unwrap();
        pending.write_chunk(b"te").unwrap();
    }
    let mut invalid = blobs.begin_upload(world.id(), 4, digest(b"test")).unwrap();
    invalid.write_chunk(b"fail").unwrap();
    assert!(matches!(invalid.finish(), Err(BlobError::Integrity)));
    let mut short = blobs.begin_upload(world.id(), 4, digest(b"test")).unwrap();
    short.write_chunk(b"te").unwrap();
    assert!(matches!(short.finish(), Err(BlobError::Integrity)));
    let mut over = blobs.begin_upload(world.id(), 4, digest(b"test")).unwrap();
    assert!(matches!(over.write_chunk(b"extra"), Err(BlobError::Limit)));
    over.write_chunk(b"test").unwrap();
    let reference = over.finish().unwrap();
    assert_eq!(blobs.length(world.id(), &reference).unwrap(), 4);
    assert!(matches!(
        blobs.begin_upload(world.id(), limits().max_blob_bytes + 1, [0; 32]),
        Err(BlobError::Limit)
    ));
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 2);
    assert_eq!(blobs.collect(&worlds).unwrap(), 1);
}

#[test]
fn reopen_validates_content_and_requires_explicit_host_restoration() {
    let directory = Directory::new();
    let mut worlds = WorldStore::new().unwrap();
    let id = worlds.create_world().unwrap();
    let reference;
    {
        let mut blobs = BlobStore::open(&directory.0, limits()).unwrap();
        assert!(matches!(
            BlobStore::open(&directory.0, limits()),
            Err(BlobError::Busy)
        ));
        reference = upload(&mut blobs, worlds.world(id).unwrap(), b"durable");
        attach(worlds.world_mut(id).unwrap(), reference.clone());
    }
    let mut blobs = BlobStore::open(&directory.0, limits()).unwrap();
    assert!(matches!(
        blobs.length(id, &reference),
        Err(BlobError::Unavailable)
    ));
    blobs.restore_world(worlds.world(id).unwrap()).unwrap();
    assert_eq!(blobs.collect(&worlds).unwrap(), 0);
    assert_eq!(blobs.length(id, &reference).unwrap(), 7);
    drop(blobs);
    let object = fs::read_dir(&directory.0)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(object, b"corrupt").unwrap();
    assert!(matches!(
        BlobStore::open(&directory.0, limits()),
        Err(BlobError::Integrity)
    ));
    assert!(!directory.0.join(".lock").exists());
}

#[test]
fn metadata_quotas_staging_cleanup_and_empty_content() {
    let directory = Directory::new();
    let mut worlds = WorldStore::new().unwrap();
    let a = worlds.create_world().unwrap();
    let b = worlds.create_world().unwrap();
    let policy = BlobLimits {
        max_objects: 1,
        max_grants: 1,
        ..limits()
    };
    {
        let mut blobs = BlobStore::open(&directory.0, policy).unwrap();
        let reference = upload(&mut blobs, worlds.world(a).unwrap(), b"");
        assert_eq!(blobs.read_range(a, &reference, 0, &mut [0; 16]).unwrap(), 0);
        assert!(matches!(
            blobs.share(a, b, &reference),
            Err(BlobError::Limit)
        ));
        assert!(matches!(
            blobs.begin_upload(a, 1, digest(b"a")),
            Err(BlobError::Limit)
        ));
        assert_eq!(blobs.collect(&worlds).unwrap(), 1);
    }
    fs::write(directory.0.join("upload-9.tmp"), b"unfinished").unwrap();
    fs::write(directory.0.join("host-note"), b"preserve").unwrap();
    fs::write(directory.0.join(".lock"), b"").unwrap();
    assert!(matches!(
        BlobStore::open(&directory.0, policy),
        Err(BlobError::Busy)
    ));
    fs::remove_file(directory.0.join(".lock")).unwrap(); // host establishes no live owner
    let blobs = BlobStore::open(&directory.0, policy).unwrap();
    assert!(!directory.0.join("upload-9.tmp").exists());
    assert!(directory.0.join("host-note").exists());
    drop(blobs);
}

#[test]
fn restore_rejects_malformed_and_missing_keys_without_granting_partial_access() {
    let directory = Directory::new();
    let mut worlds = WorldStore::new().unwrap();
    let a = worlds.create_world().unwrap();
    let b = worlds.create_world().unwrap();
    let mut blobs = BlobStore::open(&directory.0, limits()).unwrap();
    let real = upload(&mut blobs, worlds.world(a).unwrap(), b"real");
    let rebound = worlds.world(b).unwrap().blob_reference(real.key().to_vec());
    attach(worlds.world_mut(b).unwrap(), rebound.clone());
    let missing = worlds.world(b).unwrap().blob_reference(vec![0; 32]);
    let entity = attach(worlds.world_mut(b).unwrap(), missing);
    assert!(matches!(
        blobs.restore_world(worlds.world(b).unwrap()),
        Err(BlobError::Unavailable)
    ));
    assert!(matches!(
        blobs.length(b, &rebound),
        Err(BlobError::Unavailable)
    ));
    worlds.world_mut(b).unwrap().delete_entity(entity).unwrap();
    let malformed = worlds.world(b).unwrap().blob_reference(vec![1]);
    attach(worlds.world_mut(b).unwrap(), malformed);
    assert!(matches!(
        blobs.restore_world(worlds.world(b).unwrap()),
        Err(BlobError::Unavailable)
    ));
    assert!(matches!(
        blobs.length(b, &rebound),
        Err(BlobError::Unavailable)
    ));
}
