use super::*;
use framework_runtime_core::network::EventSource;

fn source(f: &Fixture, service: bool, contract: &str, event: &str) -> EventSource {
    EventSource {
        target: u8::from(service),
        entity: (!service).then_some(f.entity),
        concrete: if service { SERVICE } else { DEVICE }.into(),
        fingerprint: f.fingerprint.clone(),
        contract: format!("test:calls@1.0.0/{contract}"),
        contract_fingerprint: f.fingerprint.clone(),
        event: event.into(),
    }
}
async fn subscribe(peer: &Peer, world: u64, source: &EventSource) -> u64 {
    let reply = peer
        .request(
            Some(world),
            op::SUBSCRIBE_EVENT,
            &protocol::event_source_type(),
            &source.value(),
        )
        .await
        .unwrap();
    assert_eq!(reply.kind, Kind::Reply, "{reply:?}");
    let fields = protocol::into_tuple(
        peer.protocol()
            .decode_body(
                &protocol::subscription_snapshot_type(types(vec![])),
                &reply.body,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(fields[1..], [Value::U64(0), tuple(vec![])]);
    protocol::u64_value(fields.first().cloned()).unwrap()
}
async fn publish(peer: &Peer, world: u64, source: &EventSource, payload: Vec<u8>) -> Envelope {
    peer.request(
        Some(world),
        op::PUBLISH_EVENT,
        &protocol::publish_event_type(),
        &tuple(vec![source.value(), Value::Bytes(payload)]),
    )
    .await
    .unwrap()
}
async fn cancel(peer: &Peer, world: u64, id: u64) -> bool {
    let reply = peer
        .request(
            Some(world),
            op::UNSUBSCRIBE,
            &types(vec![primitive("u64")]),
            &tuple(vec![Value::U64(id)]),
        )
        .await
        .unwrap();
    assert_eq!(reply.kind, Kind::Reply);
    peer.protocol()
        .decode_body(&primitive("bool"), &reply.body)
        .unwrap()
        == Value::Bool(true)
}
async fn notification(events: &mut mpsc::Receiver<PeerEvent>) -> Envelope {
    timeout(Duration::from_secs(3), async {
        loop {
            match events.recv().await.unwrap() {
                PeerEvent::Notification(frame) if frame.operation == op::LIFECYCLE_CHANGED => {}
                PeerEvent::Notification(frame) => return frame,
                _ => panic!("unexpected method dispatch"),
            }
        }
    })
    .await
    .unwrap()
}
async fn event(
    peer: &Peer,
    events: &mut mpsc::Receiver<PeerEvent>,
    world: u64,
    id: u64,
    sequence: u64,
) -> Vec<u8> {
    let frame = notification(events).await;
    assert_eq!(frame.operation, op::APPLICATION_EVENT);
    assert_eq!(frame.world, Some(world));
    assert_eq!(frame.id, 0);
    let mut fields = protocol::into_tuple(
        peer.protocol()
            .decode_body(&protocol::event_notification_type(), &frame.body)
            .unwrap(),
    )
    .unwrap()
    .into_iter();
    assert_eq!(fields.next(), Some(Value::U64(id)));
    assert_eq!(fields.next(), Some(Value::U64(sequence)));
    protocol::bytes_value(fields.next()).unwrap()
}

#[tokio::test]
async fn inherited_and_concrete_events_are_live_typed_and_separate_from_runtime_notifications() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, _owner_events) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let concrete = source(&f, false, "device", "changed");
    // Publishing without subscribers succeeds and retains no event for future subscribers.
    assert_eq!(
        publish(&owner, 1, &concrete, encoded(&owner, 1)).await.kind,
        Kind::Reply
    );
    let (reader, mut events) = f.peer(BROWSER).await;
    let mut ids = Vec::new();
    for contract in ["base", "combined", "device"] {
        ids.push(subscribe(&reader, 1, &source(&f, false, contract, "changed")).await);
    }
    let local = source(&f, false, "device", "local");
    let local_id = subscribe(&reader, 1, &local).await;
    let service = source(&f, true, "worker", "finished");
    let service_id = subscribe(&reader, 1, &service).await;
    let query = tuple(vec![
        tuple(vec![
            Value::List(vec![]),
            Value::List(vec![]),
            Value::List(vec![]),
            protocol::optional(None),
        ]),
        Value::List(vec![]),
        Value::List(vec![]),
    ]);
    let reply = request(&reader, op::SUBSCRIBE_QUERY, protocol::query_type(), query).await;
    assert_eq!(reply.kind, Kind::Reply);
    for sequence in 1..=2 {
        // Repeated identical event payloads are distinct events, never coalesced state values.
        assert_eq!(
            publish(&owner, 1, &concrete, encoded(&owner, 2)).await.kind,
            Kind::Reply
        );
        for id in &ids {
            assert_eq!(
                event(&reader, &mut events, 1, *id, sequence).await,
                encoded(&reader, 2)
            );
        }
    }
    assert_eq!(
        publish(&owner, 1, &local, vec![0xf5]).await.kind,
        Kind::Reply
    );
    assert_eq!(
        event(&reader, &mut events, 1, local_id, 1).await,
        vec![0xf5]
    );
    let payload = owner
        .protocol()
        .encode_body(&text(), &Value::String("done".into()))
        .unwrap();
    assert_eq!(
        publish(&owner, 1, &service, payload.clone()).await.kind,
        Kind::Reply
    );
    assert_eq!(event(&reader, &mut events, 1, service_id, 1).await, payload);
    request(&owner, op::CREATE_ENTITY, types(vec![]), tuple(vec![])).await;
    assert_eq!(notification(&mut events).await.operation, op::QUERY_CHANGED);
    assert_eq!(
        publish(&owner, 1, &concrete, encoded(&owner, 3)).await.kind,
        Kind::Reply
    );
    for id in ids {
        assert_eq!(
            event(&reader, &mut events, 1, id, 3).await,
            encoded(&reader, 3)
        );
    }
}

#[tokio::test]
async fn only_current_ready_owner_publishes_and_unavailable_feeds_survive_owner_replacement() {
    let f = Fixture::new(ServerConfig::default()).await;
    let src = source(&f, false, "base", "changed");
    let (reader, mut events) = f.peer(BROWSER).await;
    let id = subscribe(&reader, 1, &src).await; // No registration exists yet.
    let (owner, _owner_events) = f.peer(NATIVE).await;
    registration(&owner, op::REGISTER, DEVICE).await;
    let bytes = encoded(&owner, 7);
    assert_eq!(
        error(&owner, &publish(&owner, 1, &src, bytes.clone()).await),
        "world_inactive"
    );
    assert_eq!(
        error(&reader, &publish(&reader, 1, &src, bytes.clone()).await),
        "forbidden"
    );
    let generation = lifecycle(&owner, 1).await;
    assert_eq!(
        error(&owner, &publish(&owner, 1, &src, bytes.clone()).await),
        "plugin_not_ready"
    );
    ready(&owner, generation).await;
    assert_eq!(
        publish(&owner, 1, &src, bytes.clone()).await.kind,
        Kind::Reply
    );
    assert_eq!(event(&reader, &mut events, 1, id, 1).await, bytes);
    lifecycle(&owner, 2).await;
    assert_eq!(
        error(&owner, &publish(&owner, 1, &src, bytes.clone()).await),
        "world_inactive"
    );
    let generation = lifecycle(&owner, 1).await;
    assert_eq!(
        error(&owner, &publish(&owner, 1, &src, bytes.clone()).await),
        "plugin_not_ready"
    );
    ready(&owner, generation).await;
    registration(&owner, op::UNREGISTER, DEVICE).await;
    assert_eq!(
        error(&owner, &publish(&owner, 1, &src, bytes.clone()).await),
        "not_owner"
    );
    let (replacement, _replacement_events) = f.peer(NATIVE).await;
    registration(&replacement, op::REGISTER, DEVICE).await;
    ready(&replacement, generation).await;
    assert_eq!(
        error(&owner, &publish(&owner, 1, &src, bytes.clone()).await),
        "not_owner"
    );
    assert_eq!(
        publish(&replacement, 1, &src, bytes.clone()).await.kind,
        Kind::Reply
    );
    assert_eq!(event(&reader, &mut events, 1, id, 2).await, bytes);
    replacement.close().await;
    // Wait for server teardown by attempting the operation whose precondition it releases.
    timeout(Duration::from_secs(3), async {
        loop {
            let reply = registration(&owner, op::REGISTER, DEVICE).await;
            if reply.kind == Kind::Reply {
                break;
            }
            assert_eq!(error(&owner, &reply), "already_registered");
        }
    })
    .await
    .unwrap();
    ready(&owner, generation).await;
    assert_eq!(
        publish(&owner, 1, &src, bytes.clone()).await.kind,
        Kind::Reply
    );
    assert_eq!(event(&reader, &mut events, 1, id, 3).await, bytes);
    lifecycle(&owner, 3).await;
    assert_eq!(
        error(&owner, &publish(&owner, 1, &src, bytes).await),
        "world_inactive"
    );
}

#[tokio::test]
async fn event_boundaries_reject_invalid_contracts_payloads_targets_and_permissions() {
    let f = Fixture::new(ServerConfig {
        max_event_bytes: 8,
        ..Default::default()
    })
    .await;
    let (owner, _owner_events) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (reader, mut events) = f.peer(BROWSER).await;
    let src = source(&f, false, "base", "changed");
    let id = subscribe(&reader, 1, &src).await;
    for (field, code) in [
        (0, "fingerprint_mismatch"),
        (1, "fingerprint_mismatch"),
        (2, "contract_mismatch"),
        (3, "unknown_event"),
        (4, "bad_target"),
        (5, "entity_not_found"),
    ] {
        let mut bad = src.clone();
        match field {
            0 => bad.fingerprint = "wrong".into(),
            1 => bad.contract_fingerprint = "wrong".into(),
            2 => bad.contract = SERVICE.into(),
            3 => bad.event = "run".into(),
            4 => bad.target = 1,
            _ => bad.entity = Some(999),
        }
        let reply = request(
            &reader,
            op::SUBSCRIBE_EVENT,
            protocol::event_source_type(),
            bad.value(),
        )
        .await;
        assert_eq!(error(&reader, &reply), code);
        assert_eq!(
            error(&owner, &publish(&owner, 1, &bad, vec![1]).await),
            code
        );
    }
    for bad in [vec![0xf5], vec![1, 0], vec![0x18, 1]] {
        assert_eq!(
            error(&owner, &publish(&owner, 1, &src, bad).await),
            "invalid_event"
        );
    }
    let data_source = source(&f, false, "base", "bytes-changed");
    let data_id = subscribe(&reader, 1, &data_source).await;
    let payload = owner
        .protocol()
        .encode_body(&protocol::bytes(), &Value::Bytes(vec![0; 8]))
        .unwrap();
    assert_eq!(
        error(&owner, &publish(&owner, 1, &data_source, payload).await),
        "event_limit"
    );
    let payload = owner
        .protocol()
        .encode_body(&protocol::bytes(), &Value::Bytes(vec![0; 7]))
        .unwrap();
    assert_eq!(
        publish(&owner, 1, &data_source, payload.clone()).await.kind,
        Kind::Reply
    );
    assert_eq!(event(&reader, &mut events, 1, data_id, 1).await, payload);
    assert_eq!(publish(&owner, 1, &src, vec![7]).await.kind, Kind::Reply);
    assert_eq!(event(&reader, &mut events, 1, id, 1).await, vec![7]);
    let (no_read, _events) = Peer::connect(
        &f.url,
        NATIVE,
        &[Capability::Execute],
        PeerConfig::default(),
    )
    .await
    .unwrap();
    let denied = request(
        &no_read,
        op::SUBSCRIBE_EVENT,
        protocol::event_source_type(),
        src.value(),
    )
    .await;
    assert_eq!(error(&no_read, &denied), "forbidden");
    let denied = reader
        .request(
            Some(2),
            op::SUBSCRIBE_EVENT,
            &protocol::event_source_type(),
            &src.value(),
        )
        .await
        .unwrap();
    assert_eq!(error(&reader, &denied), "world_forbidden");
}

#[tokio::test]
async fn event_sources_require_persistent_instances_and_existing_feeds_follow_restored_addresses() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, _owner_events) = f.peer(NATIVE).await;
    let (reader, mut events) = f.peer(READER).await;
    let src = source(&f, false, "device", "changed");
    let id = subscribe(&reader, 1, &src).await;
    request(
        &owner,
        op::DETACH_BEHAVIOUR,
        types(vec![primitive("u64"), text()]),
        tuple(vec![Value::U64(f.entity), Value::String(DEVICE.into())]),
    )
    .await;
    let missing = request(
        &reader,
        op::SUBSCRIBE_EVENT,
        protocol::event_source_type(),
        src.value(),
    )
    .await;
    assert_eq!(error(&reader, &missing), "instance_not_found");
    assert_eq!(
        error(&owner, &publish(&owner, 1, &src, vec![1]).await),
        "instance_not_found"
    );
    request(
        &owner,
        op::ATTACH_BEHAVIOUR,
        types(vec![primitive("u64"), text()]),
        tuple(vec![Value::U64(f.entity), Value::String(DEVICE.into())]),
    )
    .await;
    f.ready(&owner).await;
    assert_eq!(publish(&owner, 1, &src, vec![1]).await.kind, Kind::Reply);
    assert_eq!(event(&reader, &mut events, 1, id, 1).await, vec![1]);
}

#[tokio::test]
async fn event_delivery_is_world_session_scoped_and_cancel_reconnect_never_replay() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, _owner_events) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let src = source(&f, false, "combined", "changed");
    let (reader, mut events) = f.peer(NATIVE).await;
    let a = subscribe(&reader, 1, &src).await;
    let b = subscribe(&reader, 2, &src).await;
    assert_eq!(
        error(&owner, &publish(&owner, 2, &src, vec![2]).await),
        "not_owner"
    );
    let (other, _other_events) = f.peer(NATIVE).await;
    let register = other
        .request(
            Some(2),
            op::REGISTER,
            &types(vec![text()]),
            &tuple(vec![Value::String(DEVICE.into())]),
        )
        .await
        .unwrap();
    assert_eq!(register.kind, Kind::Reply);
    let reply = other
        .request(
            Some(2),
            op::LIFECYCLE,
            &types(vec![primitive("u8")]),
            &tuple(vec![Value::U8(1)]),
        )
        .await
        .unwrap();
    let fields = protocol::into_tuple(
        other
            .protocol()
            .decode_body(&types(vec![primitive("u8"), primitive("u64")]), &reply.body)
            .unwrap(),
    )
    .unwrap();
    let generation = protocol::u64_value(fields.get(1).cloned()).unwrap();
    other
        .request(
            Some(2),
            op::REPORT_LIFECYCLE,
            &types(vec![primitive("u64"), primitive("u8"), text()]),
            &tuple(vec![
                Value::U64(generation),
                Value::U8(1),
                Value::String(String::new()),
            ]),
        )
        .await
        .unwrap();
    assert_eq!(publish(&other, 2, &src, vec![2]).await.kind, Kind::Reply);
    assert_eq!(event(&reader, &mut events, 2, b, 1).await, vec![2]);
    assert_eq!(publish(&owner, 1, &src, vec![1]).await.kind, Kind::Reply);
    assert_eq!(event(&reader, &mut events, 1, a, 1).await, vec![1]);
    assert!(!cancel(&other, 1, a).await);
    assert!(cancel(&reader, 1, a).await);
    assert!(!cancel(&reader, 1, a).await);
    publish(&owner, 1, &src, vec![3]).await;
    publish(&other, 2, &src, vec![4]).await;
    assert_eq!(event(&reader, &mut events, 2, b, 2).await, vec![4]);
    reader.close().await;
    publish(&owner, 1, &src, vec![5]).await;
    let (reader, mut events) = f.peer(BROWSER).await;
    assert!(!cancel(&reader, 1, a).await);
    let fresh = subscribe(&reader, 1, &src).await;
    publish(&owner, 1, &src, vec![6]).await;
    assert_eq!(event(&reader, &mut events, 1, fresh, 1).await, vec![6]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_event_publications_follow_server_acceptance_order_without_coalescing() {
    let f = Fixture::new(ServerConfig {
        output_queue: 64,
        subscription_queue: 64,
        ..Default::default()
    })
    .await;
    let (owner, _owner_events) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (reader, mut events) = f.peer(BROWSER).await;
    let src = source(&f, false, "base", "changed");
    let id = subscribe(&reader, 1, &src).await;
    let requests = (1..=20).map(|value| {
        let source = &src;
        let owner = &owner;
        async move {
            let request = owner
                .start_request(
                    Some(1),
                    op::PUBLISH_EVENT,
                    &protocol::publish_event_type(),
                    &tuple(vec![source.value(), Value::Bytes(encoded(owner, value))]),
                )
                .await
                .unwrap();
            let id = request.id;
            assert_eq!(request.wait().await.unwrap().kind, Kind::Reply);
            (id, value)
        }
    });
    let mut accepted = futures_util::future::join_all(requests).await;
    accepted.sort_by_key(|(id, _)| *id);
    for (index, (_, value)) in accepted.into_iter().enumerate() {
        assert_eq!(
            event(&reader, &mut events, 1, id, index as u64 + 1).await,
            encoded(&reader, value)
        );
    }
}
