use super::*;
use crate::{CredentialGrant, ParticipantKind};
use framework_runtime_core::WorldStore;
use tokio::sync::mpsc;

fn fixture() -> (Arc<Host>, Vec<u8>, watch::Receiver<bool>) {
    let mut store = WorldStore::new().unwrap();
    let world = store.create_world().unwrap();
    let token = "temporary-transfer-test-credential-00000001";
    let host = Arc::new(
        Host::new(
            store,
            vec![
                CredentialGrant::new(
                    token,
                    ParticipantKind::Native,
                    [world],
                    [Capability::Invoke, Capability::Read, Capability::Execute],
                )
                .unwrap(),
            ],
            ServerConfig {
                max_message_bytes: 4096,
                max_bulk_bytes: 8192,
                bulk_total_bytes: 16384,
                max_transfers: 2,
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let hello = host
        .protocol
        .request(
            1,
            None,
            op::HELLO,
            &types(vec![
                protocol::text(),
                protocol::list(primitive("u16")),
                protocol::list(protocol::text()),
                protocol::list(primitive("u8")),
            ]),
            &tuple(vec![
                Value::String(token.into()),
                Value::List(vec![Value::U16(protocol::VERSION)]),
                Value::List(vec![
                    Value::String(protocol::VALUE_PROFILE.into()),
                    Value::String(protocol::BULK_PROFILE.into()),
                ]),
                Value::List(vec![Value::U8(0), Value::U8(3), Value::U8(5)]),
            ]),
        )
        .unwrap();
    let (output, _outgoing) = mpsc::channel(8);
    let (kill, live) = watch::channel(false);
    let (session, _) = host.authenticate(&hello, false, output, kill).unwrap();
    (host, session, live)
}
fn envelope(kind: Kind, operation: u16, id: u64, size: usize) -> Envelope {
    Envelope {
        version: protocol::VERSION,
        kind,
        id,
        world: Some(1),
        operation,
        body: vec![0x5a; size],
    }
}
fn headers(session: &[u8], data: &[u8]) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (key, value) in [
        (SESSION, hex(session)),
        ("content-length", data.len().to_string()),
        (HASH, hex(&Sha256::digest(data))),
        (WORLD, "1".into()),
        (OPERATION, op::INVOKE.to_string()),
        (KIND, "0".into()),
    ] {
        h.insert(key, value.parse().unwrap());
    }
    h
}
fn get_headers(session: &[u8], e: &Envelope) -> HeaderMap {
    let mut h = headers(session, &[]);
    for (key, value) in [
        (WORLD, e.world.unwrap().to_string()),
        (OPERATION, (e.operation & !protocol::BULK_BIT).to_string()),
        (KIND, (e.kind as u8).to_string()),
        (ID, e.id.to_string()),
    ] {
        h.insert(key, value.parse().unwrap());
    }
    h
}

#[tokio::test]
async fn upload_integrity_authorization_and_single_operation_consumption() {
    let (host, session, _) = fixture();
    let data = vec![3; 6000];
    let key = token().unwrap();
    let mut h = headers(&session, &data);
    h.insert(HASH, hex(&[0; 32]).parse().unwrap());
    assert_eq!(
        upload_inner(host.clone(), hex(&key), h, Body::from(data.clone())).await,
        Err(StatusCode::UNPROCESSABLE_ENTITY)
    );
    assert_eq!(host.transfers.bytes.available_permits(), 16384);
    let mut h = headers(&session, &data);
    h.insert(WORLD, "2".parse().unwrap());
    assert_eq!(
        upload_inner(host.clone(), hex(&key), h, Body::from(data.clone())).await,
        Err(StatusCode::FORBIDDEN)
    );
    let mut h = headers(&session, &data);
    h.insert(SESSION, hex(&[0; 24]).parse().unwrap());
    assert_eq!(
        upload_inner(host.clone(), hex(&key), h, Body::from(data.clone())).await,
        Err(StatusCode::UNAUTHORIZED)
    );
    let mut h = headers(&session, &data);
    h.insert("content-length", "9000".parse().unwrap());
    assert_eq!(
        upload_inner(host.clone(), hex(&key), h, Body::from(data.clone())).await,
        Err(StatusCode::PAYLOAD_TOO_LARGE)
    );
    upload_inner(
        host.clone(),
        hex(&key),
        headers(&session, &data),
        Body::from(data.clone()),
    )
    .await
    .unwrap();
    assert_eq!(
        upload_inner(
            host.clone(),
            hex(&key),
            headers(&session, &data),
            Body::from(data.clone())
        )
        .await,
        Err(StatusCode::CONFLICT)
    );
    let mut e = envelope(Kind::Request, op::INVOKE, 2, 0);
    reference(&mut e, key, data.len()).unwrap();
    let original = e.clone();
    e.world = Some(2);
    assert!(host.transfers.incoming(&session, &mut e).is_err());
    e = original.clone();
    assert!(host.transfers.incoming(&[0; 24], &mut e).is_err());
    e.operation = op::DISPATCH | protocol::BULK_BIT;
    assert!(host.transfers.incoming(&session, &mut e).is_err());
    e = original.clone();
    let lease = host.transfers.incoming(&session, &mut e).unwrap();
    assert_eq!(e.body, data);
    assert_eq!(e.operation, op::INVOKE);
    assert_eq!(host.transfers.bytes.available_permits(), 16384 - 6000);
    assert!(
        host.transfers
            .incoming(&session, &mut original.clone())
            .is_err()
    );
    drop(lease);
    assert_eq!(host.transfers.bytes.available_permits(), 16384);
}

#[tokio::test]
async fn downloads_bind_exact_operation_and_keep_quota_until_body_dropped() {
    let (host, session, live) = fixture();
    let mut e = envelope(Kind::Request, op::DISPATCH, 77, 6000);
    host.transfers.outgoing(&session, live, &mut e).unwrap();
    let (key, _) = descriptor(&e, 8192).unwrap();
    let mut wrong = get_headers(&session, &e);
    wrong.insert(ID, "78".parse().unwrap());
    assert_eq!(
        download_inner(host.clone(), hex(&key), wrong).await.err(),
        Some(StatusCode::NOT_FOUND)
    );
    let response = download_inner(host.clone(), hex(&key), get_headers(&session, &e))
        .await
        .unwrap();
    assert_eq!(
        header(response.headers(), HASH).unwrap(),
        hex(&Sha256::digest(vec![0x5a; 6000]))
    );
    assert_eq!(host.transfers.bytes.available_permits(), 16384 - 6000);
    assert_eq!(
        download_inner(host.clone(), hex(&key), get_headers(&session, &e))
            .await
            .err(),
        Some(StatusCode::NOT_FOUND)
    );
    host.transfers.cancel(&session, e.world, e.id);
    assert!(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .is_empty()
    );
    assert_eq!(host.transfers.bytes.available_permits(), 16384);
}

#[tokio::test]
async fn yielded_http_frames_retain_their_backing_allocation_quota() {
    let (host, session, live) = fixture();
    let mut e = envelope(Kind::Request, op::DISPATCH, 3, 6000);
    host.transfers.outgoing(&session, live, &mut e).unwrap();
    let (key, _) = descriptor(&e, 8192).unwrap();
    let response = download_inner(host.clone(), hex(&key), get_headers(&session, &e))
        .await
        .unwrap();
    let mut body = response.into_body();
    let frame = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert!(body.frame().await.is_none());
    drop(body);
    assert_eq!(host.transfers.bytes.available_permits(), 16384 - 6000);
    drop(frame);
    assert_eq!(host.transfers.bytes.available_permits(), 16384);
}

#[tokio::test]
async fn expiry_withdrawal_disconnect_and_reconnect_release_authority_and_capacity() {
    let (host, session, live) = fixture();
    let mut e = envelope(Kind::Reply, op::INVOKE, 2, 6000);
    host.transfers
        .outgoing_until(&session, live.clone(), &mut e, Instant::now())
        .unwrap();
    host.transfers.cleanup();
    assert_eq!(host.transfers.slots.available_permits(), 2);
    let mut e = envelope(Kind::Reply, op::INVOKE, 3, 6000);
    host.transfers
        .outgoing(&session, live.clone(), &mut e)
        .unwrap();
    let (key, _) = descriptor(&e, 8192).unwrap();
    let response = withdraw(State(host.clone()), Path(hex(&key)), headers(&session, &[])).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(host.transfers.slots.available_permits(), 2);
    let mut e = envelope(Kind::Reply, op::INVOKE, 4, 6000);
    host.transfers.outgoing(&session, live, &mut e).unwrap();
    let (key, _) = descriptor(&e, 8192).unwrap();
    host.state.lock().unwrap().disconnect(&session);
    assert_eq!(host.transfers.slots.available_permits(), 2);
    assert_eq!(
        download_inner(host.clone(), hex(&key), get_headers(&session, &e))
            .await
            .err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    let (_, fresh, _) = fixture();
    assert_ne!(session, fresh);
    assert_eq!(
        download_inner(host, hex(&key), get_headers(&fresh, &e))
            .await
            .err(),
        Some(StatusCode::UNAUTHORIZED)
    );
}

#[tokio::test]
async fn stalled_uploads_have_bounded_admission_and_leave_world_control_unlocked() {
    let (host, session, _) = fixture();
    let (send, receive) = mpsc::channel::<Result<Bytes, std::io::Error>>(1);
    let (started, ready) = tokio::sync::oneshot::channel();
    let chunks = stream::unfold(
        (receive, Some(started)),
        |(mut receive, mut started)| async move {
            if let Some(started) = started.take() {
                let _ = started.send(());
            }
            receive
                .recv()
                .await
                .map(|chunk| (chunk, (receive, started)))
        },
    );
    let task_host = host.clone();
    let h = headers(&session, &vec![0; 6000]);
    let key = token().unwrap();
    let task_key = key.clone();
    let task = tokio::spawn(async move {
        upload_inner(task_host, hex(&task_key), h, Body::from_stream(chunks)).await
    });
    ready.await.unwrap();
    assert_eq!(host.transfers.slots.available_permits(), 1);
    let other = host.transfers.reserve(6000).unwrap();
    assert!(host.transfers.reserve(1).is_err());
    let control = host
        .protocol
        .request(2, None, op::WORLDS, &types(vec![]), &tuple(vec![]))
        .unwrap();
    assert_eq!(host.dispatch(&session, &control).unwrap().kind, Kind::Reply);
    assert_eq!(
        withdraw(State(host.clone()), Path(hex(&key)), headers(&session, &[]))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(task.await.unwrap(), Err(StatusCode::GONE));
    drop(other);
    drop(send);
    assert_eq!(host.transfers.bytes.available_permits(), 16384);
    assert_eq!(host.transfers.slots.available_permits(), 2);
}
