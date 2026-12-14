use framework_runtime_core::network::{
    Capability, CredentialGrant, ParticipantKind, Peer, PeerConfig, Server, ServerConfig,
    protocol::{Kind, op, primitive, tuple, types},
};
use framework_runtime_core::{PreparedWorld, Value, WorldPackageLimits, WorldState, WorldStore};
use std::{
    io::{self, Write},
    time::Duration,
};
use tokio::{net::TcpListener, time::timeout};

struct GatedWriter {
    ready: Option<tokio::sync::oneshot::Sender<()>>,
    resume: std::sync::mpsc::Receiver<()>,
    bytes: Vec<u8>,
}
impl Write for GatedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(());
            self.resume.recv().map_err(io::Error::other)?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
#[tokio::test]
async fn slow_host_export_releases_world_access_and_preserves_capture_before_later_mutations() {
    let mut worlds = WorldStore::new().unwrap();
    let id = worlds.create_world().unwrap();
    worlds.world_mut(id).unwrap().create_entity().unwrap();
    worlds.world_mut(id).unwrap().start().unwrap();
    let token = "world-export-wire-test-credential-not-a-secret-01";
    let grant = CredentialGrant::new(
        token,
        ParticipantKind::Native,
        [id],
        [Capability::Read, Capability::Write, Capability::Lifecycle],
    )
    .unwrap();
    let server = Server::new(worlds, vec![grant], ServerConfig::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = server.router();
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let (peer, _events) = Peer::connect(
        &format!("ws://{address}/v1/ws"),
        token,
        &[Capability::Read, Capability::Write, Capability::Lifecycle],
        PeerConfig::default(),
    )
    .await
    .unwrap();
    assert!(server.retire_world(id).await.is_err());
    let export = server
        .prepare_world_export(id, WorldPackageLimits::default())
        .await
        .unwrap();
    let (ready, started) = tokio::sync::oneshot::channel();
    let (resume, gate) = std::sync::mpsc::channel();
    let writer = tokio::task::spawn_blocking(move || {
        let mut writer = GatedWriter {
            ready: Some(ready),
            resume: gate,
            bytes: Vec::new(),
        };
        export.write_to(&mut writer).unwrap();
        writer.bytes
    });
    timeout(Duration::from_secs(5), started)
        .await
        .unwrap()
        .unwrap();
    let reply = timeout(
        Duration::from_secs(5),
        peer.request(Some(1), op::CREATE_ENTITY, &types(vec![]), &tuple(vec![])),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(reply.kind, Kind::Reply);
    resume.send(()).unwrap();
    let package = writer.await.unwrap();
    let prepared = PreparedWorld::read_from(
        &mut std::io::Cursor::new(package),
        None,
        WorldPackageLimits::default(),
    )
    .unwrap();
    let mut destination = WorldStore::new().unwrap();
    let restored = prepared.restore(&mut destination, None).unwrap();
    let world = destination.world(restored).unwrap();
    assert_eq!(world.entities().count(), 1);
    assert_eq!(world.state(), WorldState::Inactive);
    assert_ne!(restored, id);
    let destination_grant = CredentialGrant::new(
        token,
        ParticipantKind::Browser,
        [restored],
        [Capability::Read],
    )
    .unwrap();
    let destination_server = Server::new(
        destination,
        vec![destination_grant],
        ServerConfig::default(),
    )
    .unwrap();
    let destination_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let destination_address = destination_listener.local_addr().unwrap();
    let destination_router = destination_server.router();
    let destination_task = tokio::spawn(async move {
        axum::serve(destination_listener, destination_router)
            .await
            .unwrap();
    });
    let (reader, _events) = Peer::connect(
        &format!("ws://{destination_address}/v1/ws"),
        token,
        &[Capability::Read],
        PeerConfig::default(),
    )
    .await
    .unwrap();
    let read = reader
        .request(Some(1), op::SCHEMAS, &types(vec![]), &tuple(vec![]))
        .await
        .unwrap();
    assert_eq!(read.kind, Kind::Reply);
    // Destination is validated before an explicit host source retirement.
    let stopped = peer
        .request(
            Some(1),
            op::LIFECYCLE,
            &types(vec![primitive("u8")]),
            &tuple(vec![Value::U8(3)]),
        )
        .await
        .unwrap();
    assert_eq!(stopped.kind, Kind::Reply);
    server.retire_world(id).await.unwrap();
    assert!(
        server
            .prepare_world_export(id, WorldPackageLimits::default())
            .await
            .is_err()
    );
    let read = reader
        .request(Some(1), op::SCHEMAS, &types(vec![]), &tuple(vec![]))
        .await
        .unwrap();
    assert_eq!(read.kind, Kind::Reply);
    destination_server.shutdown();
    destination_task.abort();
    let _ = destination_task.await;
    server.shutdown();
    task.abort();
    let _ = task.await;
}
