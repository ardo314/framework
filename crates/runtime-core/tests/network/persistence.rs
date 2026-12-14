use framework_runtime_core::network::{
    Capability, CredentialGrant, ParticipantKind, Peer, PeerConfig, Server, ServerConfig,
    protocol::{Kind, op, tuple, types},
};
use framework_runtime_core::{CheckpointStore, SnapshotLimits, WorldStore};
use std::{fs, path::PathBuf, time::Duration};
use tokio::{net::TcpListener, time::timeout};

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("framework-persist-wire-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn acknowledged_wire_mutations_checkpoint_and_recover_without_a_plugin() {
    let directory = Directory::new();
    let limits = SnapshotLimits::default();
    let mut store = WorldStore::new().unwrap();
    let world = store.create_world().unwrap();
    let token = "persist-wire-test-credential-not-a-secret-0001";
    let grant = CredentialGrant::new(
        token,
        ParticipantKind::Native,
        [world],
        [Capability::Read, Capability::Write],
    )
    .unwrap();
    let server = Server::new(store, vec![grant], ServerConfig::default()).unwrap();
    let checkpoints = CheckpointStore::open(&directory.0, limits).unwrap();
    let persistence = server
        .start_persistence(checkpoints, Duration::from_secs(3600))
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = server.router();
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let (peer, _events) = Peer::connect(
        &format!("ws://{address}/v1/ws"),
        token,
        &[Capability::Read, Capability::Write],
        PeerConfig::default(),
    )
    .await
    .unwrap();
    let reply = timeout(
        Duration::from_secs(5),
        peer.request(Some(1), op::CREATE_ENTITY, &types(vec![]), &tuple(vec![])),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(reply.kind, Kind::Reply);
    let generation = persistence.checkpoint_now().await.unwrap();
    assert_eq!(persistence.status().borrow().generation, Some(generation));
    persistence.stop().await;
    let checkpoints = CheckpointStore::open(&directory.0, limits).unwrap();
    let restored = checkpoints.recover().unwrap().unwrap();
    let recovered_world = restored.worlds().next().unwrap();
    assert_ne!(recovered_world, world);
    assert_eq!(
        restored.world(recovered_world).unwrap().entities().count(),
        1
    );
    assert_eq!(
        restored.world(recovered_world).unwrap().state(),
        framework_runtime_core::WorldState::Inactive
    );
    server.shutdown();
    task.abort();
    let _ = task.await;
}
