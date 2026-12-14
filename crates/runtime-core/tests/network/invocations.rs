use framework_runtime_core::network::{
    Capability, CredentialGrant, IncomingCall, Invocation, ParticipantKind, Peer, PeerConfig,
    PeerError, PeerEvent, Server, ServerConfig,
    protocol::{self, Envelope, Kind, bytes, op, primitive, text, tuple, types},
};
use framework_runtime_core::{Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use std::time::Duration;
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle, time::timeout};

const NATIVE: &str = "native-invocation-test-token-00000000001";
const BROWSER: &str = "browser-invocation-test-token-0000000001";
const READER: &str = "reader-invocation-test-token-00000000001";
const DEVICE: &str = "test:calls@1.0.0/device";
const SERVICE: &str = "test:calls@1.0.0/worker";
const SCHEMA: &str = "package test:calls@1.0.0; interface base { run: func(value: u64) -> u64; domain: func() -> result<u64, string>; echo: func(data: list<u8>) -> list<u8>; unit: func(); streaming: func() -> stream<u8>; input-stream: func(data: stream<u64>) -> u64; nested-stream: func(data: stream<stream<u64>>) -> u64; duplex-stream: func(data: stream<u64>) -> stream<u64>; multiple-streams: func(a: stream<u64>, b: stream<string>) -> tuple<stream<u64>, stream<string>>; changed: event<u64>; referenced: event<entity-ref>; bytes-changed: event<list<u8>>; } interface left implements base; interface right implements base; interface combined implements left, right; behaviour device implements combined { local: event<bool>; } service worker implements combined { finished: event<string>; }";
#[path = "invocations/bulk.rs"]
mod bulk;
#[path = "invocations/events.rs"]
mod events;
#[path = "invocations/streams.rs"]
mod streams;

const CAPS: &[Capability] = &[
    Capability::Read,
    Capability::Write,
    Capability::Execute,
    Capability::Lifecycle,
    Capability::Invoke,
];

struct Fixture {
    server: Server,
    task: JoinHandle<()>,
    url: String,
    fingerprint: String,
    entity: u64,
}
impl Fixture {
    async fn new(config: ServerConfig) -> Self {
        let schemas = compile_packages(&[SchemaSource {
            name: "calls.framework",
            text: SCHEMA,
        }])
        .unwrap();
        let fingerprint = schemas.packages()[0].fingerprint().to_owned();
        let mut store = WorldStore::new().unwrap();
        let a = store.create_world().unwrap();
        let b = store.create_world().unwrap();
        let world = store.world_mut(a).unwrap();
        world.install_packages(&schemas).unwrap();
        let entity = world.create_entity().unwrap();
        world.attach_behaviour(entity, DEVICE).unwrap();
        world.declare_service(SERVICE).unwrap();
        let entity = entity.id().to_u64();
        let other_world = store.world_mut(b).unwrap();
        other_world.install_packages(&schemas).unwrap();
        let other_entity = other_world.create_entity().unwrap();
        assert_eq!(other_entity.id().to_u64(), entity);
        other_world.attach_behaviour(other_entity, DEVICE).unwrap();
        other_world.declare_service(SERVICE).unwrap();
        let grants = vec![
            CredentialGrant::new(
                NATIVE,
                ParticipantKind::Native,
                [a, b],
                CAPS.iter().copied(),
            )
            .unwrap(),
            CredentialGrant::new(
                BROWSER,
                ParticipantKind::Browser,
                [a],
                [Capability::Read, Capability::Invoke],
            )
            .unwrap(),
            CredentialGrant::new(READER, ParticipantKind::Native, [a], [Capability::Read]).unwrap(),
        ];
        let server = Server::new(store, grants, config).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/v1/ws", listener.local_addr().unwrap());
        let router = server.router();
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            server,
            task,
            url,
            fingerprint,
            entity,
        }
    }
    async fn peer(&self, token: &str) -> (Peer, mpsc::Receiver<PeerEvent>) {
        Peer::connect(&self.url, token, CAPS, PeerConfig::default())
            .await
            .unwrap()
    }
    fn call(&self, peer: &Peer, service: bool, value: u64) -> Invocation {
        Invocation {
            target: u8::from(service),
            entity: (!service).then_some(self.entity),
            concrete: if service { SERVICE } else { DEVICE }.into(),
            fingerprint: self.fingerprint.clone(),
            method: "run".into(),
            arguments: peer
                .protocol()
                .encode_body(
                    &types(vec![primitive("u64")]),
                    &tuple(vec![Value::U64(value)]),
                )
                .unwrap(),
            timeout: Duration::from_secs(3),
        }
    }
    async fn ready(&self, peer: &Peer) {
        registration(peer, op::REGISTER, DEVICE).await;
        registration(peer, op::REGISTER, SERVICE).await;
        let generation = lifecycle(peer, 1).await;
        ready(peer, generation).await;
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.shutdown();
        self.task.abort();
    }
}
async fn request(
    peer: &Peer,
    operation: u16,
    shape: framework_schema::ValueType,
    value: Value,
) -> Envelope {
    timeout(
        Duration::from_secs(3),
        peer.request(Some(1), operation, &shape, &value),
    )
    .await
    .unwrap()
    .unwrap()
}
async fn registration(peer: &Peer, operation: u16, concrete: &str) -> Envelope {
    request(
        peer,
        operation,
        types(vec![text()]),
        tuple(vec![Value::String(concrete.into())]),
    )
    .await
}
async fn lifecycle(peer: &Peer, action: u8) -> u64 {
    let reply = request(
        peer,
        op::LIFECYCLE,
        types(vec![primitive("u8")]),
        tuple(vec![Value::U8(action)]),
    )
    .await;
    assert_eq!(reply.kind, Kind::Reply);
    let values = protocol::into_tuple(
        peer.protocol()
            .decode_body(&types(vec![primitive("u8"), primitive("u64")]), &reply.body)
            .unwrap(),
    )
    .unwrap();
    protocol::u64_value(values.into_iter().nth(1)).unwrap()
}
async fn ready(peer: &Peer, generation: u64) {
    let reply = request(
        peer,
        op::REPORT_LIFECYCLE,
        types(vec![primitive("u64"), primitive("u8"), text()]),
        tuple(vec![
            Value::U64(generation),
            Value::U8(1),
            Value::String(String::new()),
        ]),
    )
    .await;
    assert_eq!(reply.kind, Kind::Reply);
}
async fn incoming(events: &mut mpsc::Receiver<PeerEvent>) -> IncomingCall {
    timeout(Duration::from_secs(3), async {
        loop {
            if let PeerEvent::Invocation(call) = events.recv().await.unwrap() {
                return call;
            }
        }
    })
    .await
    .unwrap()
}
fn error(peer: &Peer, envelope: &Envelope) -> String {
    assert_eq!(envelope.kind, Kind::Error, "{envelope:?}");
    let values = protocol::into_tuple(
        peer.protocol()
            .decode_body(&types(vec![text(), text()]), &envelope.body)
            .unwrap(),
    )
    .unwrap();
    protocol::text_value(values.into_iter().next()).unwrap()
}
fn encoded(peer: &Peer, value: u64) -> Vec<u8> {
    peer.protocol()
        .encode_body(&primitive("u64"), &Value::U64(value))
        .unwrap()
}
fn result(peer: &Peer, envelope: &Envelope) -> Vec<u8> {
    assert_eq!(
        envelope.kind,
        Kind::Reply,
        "{}",
        if envelope.kind == Kind::Error {
            error(peer, envelope)
        } else {
            String::new()
        }
    );
    protocol::bytes_value(
        protocol::into_tuple(
            peer.protocol()
                .decode_body(&types(vec![bytes()]), &envelope.body)
                .unwrap(),
        )
        .unwrap()
        .into_iter()
        .next(),
    )
    .unwrap()
}

#[tokio::test]
async fn identical_concrete_types_and_entity_ids_route_to_separate_world_owners() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (a, mut a_events) = f.peer(NATIVE).await;
    f.ready(&a).await;
    let (b, mut b_events) = f.peer(NATIVE).await;
    let register = b
        .request(
            Some(2),
            op::REGISTER,
            &types(vec![text()]),
            &tuple(vec![Value::String(DEVICE.into())]),
        )
        .await
        .unwrap();
    assert_eq!(register.kind, Kind::Reply);
    let start = b
        .request(
            Some(2),
            op::LIFECYCLE,
            &types(vec![primitive("u8")]),
            &tuple(vec![Value::U8(1)]),
        )
        .await
        .unwrap();
    assert_eq!(start.kind, Kind::Reply);
    let generation = protocol::into_tuple(
        b.protocol()
            .decode_body(&types(vec![primitive("u8"), primitive("u64")]), &start.body)
            .unwrap(),
    )
    .unwrap()
    .pop()
    .unwrap();
    let ready = b
        .request(
            Some(2),
            op::REPORT_LIFECYCLE,
            &types(vec![primitive("u64"), primitive("u8"), text()]),
            &tuple(vec![generation, Value::U8(1), Value::String(String::new())]),
        )
        .await
        .unwrap();
    assert_eq!(ready.kind, Kind::Reply);
    let first = a.start_invocation(1, &f.call(&a, false, 1)).await.unwrap();
    let second = a.start_invocation(2, &f.call(&a, false, 2)).await.unwrap();
    let first_work = incoming(&mut a_events).await;
    let second_work = incoming(&mut b_events).await;
    assert_eq!(first_work.request.world, Some(1));
    assert_eq!(second_work.request.world, Some(2));
    second_work.respond(encoded(&b, 22)).await.unwrap();
    first_work.respond(encoded(&a, 11)).await.unwrap();
    assert_eq!(result(&a, &first.wait().await.unwrap()), encoded(&a, 11));
    assert_eq!(result(&a, &second.wait().await.unwrap()), encoded(&a, 22));
    let (browser, _events) = f.peer(BROWSER).await;
    assert_eq!(
        error(
            &browser,
            &browser
                .invoke(2, &f.call(&browser, false, 0))
                .await
                .unwrap()
        ),
        "world_forbidden"
    );
}

#[tokio::test]
async fn incoming_overload_disconnects_owner_instead_of_blocking_reader() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, mut events) = Peer::connect(
        &f.url,
        NATIVE,
        CAPS,
        PeerConfig {
            max_incoming: 1,
            ..PeerConfig::default()
        },
    )
    .await
    .unwrap();
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let first = caller
        .start_invocation(1, &f.call(&caller, false, 1))
        .await
        .unwrap();
    let work = incoming(&mut events).await;
    let second = caller
        .start_invocation(1, &f.call(&caller, true, 2))
        .await
        .unwrap();
    assert_eq!(
        error(&caller, &first.wait().await.unwrap()),
        "callee_disconnected"
    );
    assert_eq!(
        error(&caller, &second.wait().await.unwrap()),
        "callee_disconnected"
    );
    assert_eq!(
        work.respond(encoded(&owner, 1)).await,
        Err(PeerError::Closed)
    );
}

#[tokio::test]
async fn inherited_behaviour_service_concurrency_and_domain_results() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, mut events) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _caller_events) = f.peer(BROWSER).await;
    assert!(!caller.capabilities().contains(&Capability::Execute));
    assert_eq!(
        error(&caller, &registration(&caller, op::REGISTER, DEVICE).await),
        "forbidden"
    );
    let a = caller
        .start_invocation(1, &f.call(&caller, false, 10))
        .await
        .unwrap();
    let b = caller
        .start_invocation(1, &f.call(&caller, true, 20))
        .await
        .unwrap();
    let first = incoming(&mut events).await;
    let second = incoming(&mut events).await;
    assert_eq!(
        Invocation::decode(owner.protocol(), &first.request)
            .unwrap()
            .concrete,
        DEVICE
    );
    second.respond(encoded(&owner, 22)).await.unwrap();
    first.respond(encoded(&owner, 11)).await.unwrap();
    assert_eq!(
        result(&caller, &a.wait().await.unwrap()),
        encoded(&caller, 11)
    );
    assert_eq!(
        result(&caller, &b.wait().await.unwrap()),
        encoded(&caller, 22)
    );
    for (method, output) in [
        ("domain", vec![0x82, 0x01, 0x63, b'b', b'a', b'd']),
        ("unit", vec![0x80]),
    ] {
        let mut call = f.call(&caller, true, 0);
        call.method = method.into();
        call.arguments = vec![0x80];
        let wait = caller.start_invocation(1, &call).await.unwrap();
        incoming(&mut events)
            .await
            .respond(output.clone())
            .await
            .unwrap();
        assert_eq!(result(&caller, &wait.wait().await.unwrap()), output);
    }
}

#[tokio::test]
async fn nested_self_calls_and_bidirectional_large_frames_do_not_block_readers() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (peer, mut events) = f.peer(NATIVE).await;
    f.ready(&peer).await;
    let parent = peer
        .start_invocation(1, &f.call(&peer, false, 1))
        .await
        .unwrap();
    let parent_call = incoming(&mut events).await;
    let child = peer
        .start_invocation(1, &f.call(&peer, true, 2))
        .await
        .unwrap();
    incoming(&mut events)
        .await
        .respond(encoded(&peer, 3))
        .await
        .unwrap();
    let value = result(&peer, &child.wait().await.unwrap());
    parent_call.respond(value.clone()).await.unwrap();
    assert_eq!(result(&peer, &parent.wait().await.unwrap()), value);
    let payload = vec![7; 200_000];
    let mut call = f.call(&peer, false, 0);
    call.method = "echo".into();
    call.arguments = peer
        .protocol()
        .encode_body(
            &types(vec![bytes()]),
            &tuple(vec![Value::Bytes(payload.clone())]),
        )
        .unwrap();
    let a = peer.start_invocation(1, &call).await.unwrap();
    let a_call = incoming(&mut events).await;
    let b = peer.start_invocation(1, &call).await.unwrap();
    let b_call = incoming(&mut events).await;
    let output = peer
        .protocol()
        .encode_body(&bytes(), &Value::Bytes(payload))
        .unwrap();
    let (a_sent, b_sent) = tokio::join!(
        a_call.respond(output.clone()),
        b_call.respond(output.clone())
    );
    a_sent.unwrap();
    b_sent.unwrap();
    assert_eq!(result(&peer, &a.wait().await.unwrap()), output);
    assert_eq!(result(&peer, &b.wait().await.unwrap()), output);
}

#[tokio::test]
async fn invalid_calls_are_rejected_and_invalid_results_are_framework_errors() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (peer, mut events) = f.peer(NATIVE).await;
    f.ready(&peer).await;
    let call = f.call(&peer, false, 1);
    for (field, expected) in [
        (0, "invalid_arguments"),
        (1, "fingerprint_mismatch"),
        (2, "unknown_method"),
        (3, "bad_target"),
        (4, "bad_deadline"),
        (5, "invalid_arguments"),
    ] {
        let mut invalid = call.clone();
        match field {
            0 => invalid.arguments = vec![0x80],
            1 => invalid.fingerprint = "bad".into(),
            2 => invalid.method = "absent".into(),
            3 => invalid.target = 9,
            4 => invalid.timeout = Duration::ZERO,
            _ => {
                invalid.method = "input-stream".into();
                invalid.arguments = vec![0x81, 0];
            }
        }
        let reply = peer.invoke(1, &invalid).await.unwrap();
        assert_eq!(error(&peer, &reply), expected);
    }
    assert_eq!(
        error(&peer, &peer.invoke(2, &call).await.unwrap()),
        "implementation_unavailable"
    );
    let (reader, _events) = f.peer(READER).await;
    assert_eq!(
        error(&reader, &reader.invoke(1, &call).await.unwrap()),
        "forbidden"
    );
    assert_eq!(
        error(&reader, &reader.invoke(2, &call).await.unwrap()),
        "forbidden"
    );
    let wait = peer.start_invocation(1, &call).await.unwrap();
    incoming(&mut events)
        .await
        .respond(vec![0x80])
        .await
        .unwrap();
    assert_eq!(error(&peer, &wait.wait().await.unwrap()), "invalid_result");
    let wait = peer.start_invocation(1, &call).await.unwrap();
    incoming(&mut events)
        .await
        .fail("device unavailable")
        .await
        .unwrap();
    assert_eq!(
        error(&peer, &wait.wait().await.unwrap()),
        "implementation_error"
    );
}

#[tokio::test]
async fn cancellation_deadline_and_dropped_wait_keep_capacity_until_acknowledged() {
    let config = ServerConfig {
        max_calls: 2,
        calls_per_caller: 2,
        calls_per_callee: 1,
        ..ServerConfig::default()
    };
    let f = Fixture::new(config).await;
    let (owner, mut events) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let call = f.call(&caller, false, 1);
    let wait = caller.start_invocation(1, &call).await.unwrap();
    let work = incoming(&mut events).await;
    let mut signal = work.cancellation();
    assert_eq!(caller.cancel(1, wait.id).await.unwrap().kind, Kind::Reply);
    assert_eq!(error(&caller, &wait.wait().await.unwrap()), "cancelled");
    assert_eq!(signal.cancelled().await, "cancelled");
    assert_eq!(
        error(&caller, &caller.invoke(1, &call).await.unwrap()),
        "call_limit"
    );
    work.respond(encoded(&owner, 999)).await.unwrap();
    // Same-owner ordinary request is an ordering barrier for the late acknowledgement.
    lifecycle(&owner, 0).await;
    let mut short = call.clone();
    short.timeout = Duration::from_millis(100);
    let wait = caller.start_invocation(1, &short).await.unwrap();
    let work = incoming(&mut events).await;
    let mut signal = work.cancellation();
    assert_eq!(
        error(&caller, &wait.wait().await.unwrap()),
        "deadline_exceeded"
    );
    assert_eq!(signal.cancelled().await, "deadline_exceeded");
    work.respond(encoded(&owner, 999)).await.unwrap();
    lifecycle(&owner, 0).await;
    let wait = caller.start_invocation(1, &call).await.unwrap();
    let work = incoming(&mut events).await;
    let mut signal = work.cancellation();
    drop(wait);
    assert_eq!(
        timeout(Duration::from_secs(2), signal.cancelled())
            .await
            .unwrap(),
        "cancelled"
    );
    drop(work);
}

#[tokio::test]
async fn replacement_pause_stop_and_disconnect_fence_in_flight_ownership() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (old, mut old_events) = f.peer(NATIVE).await;
    f.ready(&old).await;
    let (new, mut new_events) = f.peer(NATIVE).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let call = f.call(&caller, false, 1);
    assert_eq!(
        error(&new, &registration(&new, op::REGISTER, DEVICE).await),
        "already_registered"
    );
    let wait_old = caller.start_invocation(1, &call).await.unwrap();
    let old_work = incoming(&mut old_events).await;
    assert_eq!(
        registration(&old, op::UNREGISTER, DEVICE).await.kind,
        Kind::Reply
    );
    assert_eq!(
        registration(&new, op::REGISTER, DEVICE).await.kind,
        Kind::Reply
    );
    ready(&new, lifecycle(&new, 0).await).await;
    let wait_new = caller.start_invocation(1, &call).await.unwrap();
    incoming(&mut new_events)
        .await
        .respond(encoded(&new, 2))
        .await
        .unwrap();
    old_work.respond(encoded(&old, 1)).await.unwrap();
    assert_eq!(
        result(&caller, &wait_new.wait().await.unwrap()),
        encoded(&caller, 2)
    );
    assert_eq!(
        result(&caller, &wait_old.wait().await.unwrap()),
        encoded(&caller, 1)
    );
    let wait = caller.start_invocation(1, &call).await.unwrap();
    let work = incoming(&mut new_events).await;
    lifecycle(&new, 2).await;
    assert_eq!(
        error(&caller, &caller.invoke(1, &call).await.unwrap()),
        "world_inactive"
    );
    work.respond(encoded(&new, 3)).await.unwrap();
    assert_eq!(
        result(&caller, &wait.wait().await.unwrap()),
        encoded(&caller, 3)
    );
    ready(&new, lifecycle(&new, 1).await).await;
    let wait = caller.start_invocation(1, &call).await.unwrap();
    let work = incoming(&mut new_events).await;
    let mut signal = work.cancellation();
    lifecycle(&new, 3).await;
    ready(&new, lifecycle(&new, 1).await).await;
    assert_eq!(error(&caller, &wait.wait().await.unwrap()), "world_stopped");
    assert_eq!(signal.cancelled().await, "world_stopped");
    work.respond(encoded(&new, 4)).await.unwrap();
    let wait = caller.start_invocation(1, &call).await.unwrap();
    let _work = incoming(&mut new_events).await;
    new.close().await;
    assert_eq!(
        error(&caller, &wait.wait().await.unwrap()),
        "callee_disconnected"
    );
    assert_eq!(
        error(&caller, &caller.invoke(1, &call).await.unwrap()),
        "implementation_unavailable"
    );
}

#[tokio::test]
async fn unacknowledged_cancellation_disconnects_owner_and_local_capacity_fails_fast() {
    let f = Fixture::new(ServerConfig {
        cancellation_grace: Duration::from_millis(100),
        ..ServerConfig::default()
    })
    .await;
    let (owner, mut events) = Peer::connect(
        &f.url,
        NATIVE,
        CAPS,
        PeerConfig {
            max_pending: 1,
            ..PeerConfig::default()
        },
    )
    .await
    .unwrap();
    f.ready(&owner).await;
    let call = f.call(&owner, false, 1);
    let wait = owner.start_invocation(1, &call).await.unwrap();
    let work = incoming(&mut events).await;
    let mut signal = work.cancellation();
    assert!(matches!(
        owner.start_invocation(1, &call).await,
        Err(PeerError::Limit)
    ));
    drop(wait);
    assert_eq!(
        timeout(Duration::from_secs(2), signal.cancelled())
            .await
            .unwrap(),
        "cancelled"
    );
    // Ignoring cancellation eventually closes the transport; no hardware-stop claim.
    timeout(Duration::from_secs(2), async {
        while events.recv().await.is_some() {}
    })
    .await
    .unwrap();
    assert_eq!(
        work.respond(encoded(&owner, 1)).await,
        Err(PeerError::Closed)
    );
}

#[tokio::test]
async fn cross_plugin_nested_calls_and_caller_disconnect_cancel_without_replay() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (a, mut a_events) = f.peer(NATIVE).await;
    let (b, mut b_events) = f.peer(NATIVE).await;
    assert_eq!(
        registration(&a, op::REGISTER, DEVICE).await.kind,
        Kind::Reply
    );
    assert_eq!(
        registration(&b, op::REGISTER, SERVICE).await.kind,
        Kind::Reply
    );
    let generation = lifecycle(&a, 1).await;
    ready(&a, generation).await;
    let (caller, _events) = f.peer(BROWSER).await;
    assert_eq!(
        error(
            &caller,
            &caller.invoke(1, &f.call(&caller, true, 0)).await.unwrap()
        ),
        "plugin_not_ready"
    );
    let parent = caller
        .start_invocation(1, &f.call(&caller, false, 1))
        .await
        .unwrap();
    let parent_work = incoming(&mut a_events).await;
    ready(&b, generation).await;
    let child = a.start_invocation(1, &f.call(&a, true, 2)).await.unwrap();
    let child_work = incoming(&mut b_events).await;
    let grandchild = b.start_invocation(1, &f.call(&b, false, 3)).await.unwrap();
    incoming(&mut a_events)
        .await
        .respond(encoded(&a, 4))
        .await
        .unwrap();
    child_work
        .respond(result(&b, &grandchild.wait().await.unwrap()))
        .await
        .unwrap();
    parent_work
        .respond(result(&a, &child.wait().await.unwrap()))
        .await
        .unwrap();
    assert_eq!(
        result(&caller, &parent.wait().await.unwrap()),
        encoded(&caller, 4)
    );
    let wait = caller
        .start_invocation(1, &f.call(&caller, false, 1))
        .await
        .unwrap();
    let work = incoming(&mut a_events).await;
    let mut signal = work.cancellation();
    let child = a.start_invocation(1, &f.call(&a, true, 2)).await.unwrap();
    let child_work = incoming(&mut b_events).await;
    let mut child_signal = child_work.cancellation();
    caller.close().await;
    assert_eq!(
        timeout(Duration::from_secs(2), signal.cancelled())
            .await
            .unwrap(),
        "caller_disconnected"
    );
    assert_eq!(child_signal.reason(), None);
    // Application propagates cancellation explicitly by withdrawing its nested wait.
    drop(child);
    assert_eq!(
        timeout(Duration::from_secs(2), child_signal.cancelled())
            .await
            .unwrap(),
        "cancelled"
    );
    drop(child_work);
    drop(work);
    drop(wait);
}

#[tokio::test]
async fn global_capacity_and_local_wait_timeout_are_bounded() {
    let f = Fixture::new(ServerConfig {
        max_calls: 1,
        calls_per_caller: 1,
        calls_per_callee: 1,
        ..ServerConfig::default()
    })
    .await;
    let (owner, mut events) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = Peer::connect(
        &f.url,
        BROWSER,
        CAPS,
        PeerConfig {
            request_timeout: Duration::from_millis(100),
            ..PeerConfig::default()
        },
    )
    .await
    .unwrap();
    let (other, _events) = f.peer(BROWSER).await;
    let wait = caller
        .start_invocation(1, &f.call(&caller, false, 1))
        .await
        .unwrap();
    let work = incoming(&mut events).await;
    let mut signal = work.cancellation();
    assert_eq!(
        error(
            &other,
            &other.invoke(1, &f.call(&other, false, 2)).await.unwrap()
        ),
        "call_limit"
    );
    assert!(matches!(wait.wait().await, Err(PeerError::Timeout)));
    assert_eq!(
        timeout(Duration::from_secs(2), signal.cancelled())
            .await
            .unwrap(),
        "cancelled"
    );
    drop(work);
}

#[tokio::test]
async fn spoofed_response_closes_offender_without_completing_another_owners_call() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{connect_async, tungstenite::Message};
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, mut events) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let wait = caller
        .start_invocation(1, &f.call(&caller, false, 1))
        .await
        .unwrap();
    let work = incoming(&mut events).await;
    let (mut socket, _) = connect_async(&f.url).await.unwrap();
    let p = owner.protocol();
    let hello = p
        .request(
            1,
            None,
            op::HELLO,
            &types(vec![
                text(),
                protocol::list(primitive("u16")),
                protocol::list(text()),
                protocol::list(primitive("u8")),
            ]),
            &tuple(vec![
                Value::String(NATIVE.into()),
                Value::List(vec![Value::U16(1)]),
                Value::List(vec![Value::String(protocol::VALUE_PROFILE.into())]),
                Value::Bytes(vec![3]),
            ]),
        )
        .unwrap();
    socket
        .send(Message::Binary(p.encode(&hello).unwrap().into()))
        .await
        .unwrap();
    assert!(matches!(socket.next().await, Some(Ok(Message::Binary(_)))));
    let forged = Envelope {
        version: 1,
        kind: Kind::Reply,
        id: work.request.id,
        world: work.request.world,
        operation: op::DISPATCH,
        body: p
            .encode_body(
                &types(vec![bytes()]),
                &tuple(vec![Value::Bytes(encoded(&owner, 666))]),
            )
            .unwrap(),
    };
    socket
        .send(Message::Binary(p.encode(&forged).unwrap().into()))
        .await
        .unwrap();
    assert!(!matches!(
        timeout(Duration::from_secs(2), socket.next())
            .await
            .unwrap(),
        Some(Ok(Message::Binary(_)))
    ));
    work.respond(encoded(&owner, 7)).await.unwrap();
    assert_eq!(
        result(&caller, &wait.wait().await.unwrap()),
        encoded(&caller, 7)
    );
}
