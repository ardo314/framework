use super::*;

fn query_value(fingerprint: &str, required: Option<(u8, &str)>) -> Value {
    let mut filter = protocol::into_tuple(empty_filter()).unwrap();
    if let Some((kind, name)) = required {
        filter[0] = Value::List(vec![tuple(vec![
            Value::U8(kind),
            Value::String(name.into()),
        ])]);
    }
    tuple(vec![
        tuple(filter),
        Value::List(vec![tuple(vec![
            Value::String(COMPONENT.into()),
            Value::String(fingerprint.into()),
        ])]),
        Value::List(vec![]),
    ])
}
async fn subscribe(client: &mut Client, world: u64, query: Value) -> (u64, Value) {
    let reply = client
        .call(
            Some(world),
            op::SUBSCRIBE_QUERY,
            protocol::query_type(),
            query,
        )
        .await;
    assert_eq!(reply.kind, Kind::Reply, "{reply:?}");
    let mut values = protocol::into_tuple(client.decode(
        &reply,
        protocol::subscription_snapshot_type(protocol::query_result_type()),
    ))
    .unwrap()
    .into_iter();
    let id = protocol::u64_value(values.next()).unwrap();
    assert_eq!(values.next(), Some(Value::U64(0)));
    (id, values.next().unwrap())
}
async fn unsubscribe(client: &mut Client, world: u64, id: u64) -> bool {
    let reply = client
        .call(
            Some(world),
            op::UNSUBSCRIBE,
            types(vec![primitive("u64")]),
            tuple(vec![Value::U64(id)]),
        )
        .await;
    assert_eq!(reply.kind, Kind::Reply);
    client.decode(&reply, primitive("bool")) == Value::Bool(true)
}
async fn change(client: &mut Client, id: u64, sequence: u64) -> Vec<Value> {
    let frame = client.receive().await;
    assert_eq!(frame.kind, Kind::Notification);
    assert_eq!(frame.operation, op::QUERY_CHANGED);
    assert_eq!(frame.world, Some(1));
    assert_eq!(frame.id, 0);
    let mut values =
        protocol::into_tuple(client.decode(&frame, protocol::query_changed_type())).unwrap();
    assert_eq!(values.remove(0), Value::U64(id));
    assert_eq!(values.remove(0), Value::U64(sequence));
    values
}
fn row(entity: u64, value: Option<u8>) -> Value {
    tuple(vec![
        Value::U64(entity),
        Value::List(vec![protocol::optional(
            value.map(|v| Value::Bytes(vec![0x81, v])),
        )]),
    ])
}
fn lists(added: Vec<Value>, removed: Vec<u64>, updated: Vec<Value>) -> Vec<Value> {
    vec![
        Value::List(added),
        Value::List(removed.into_iter().map(Value::U64).collect()),
        Value::List(updated),
    ]
}

#[tokio::test]
async fn query_membership_and_projected_values_have_separate_ordered_changes() {
    let f = Fixture::new(ServerConfig::default()).await;
    let mut writer = f.client(NATIVE).await;
    let entity = writer.create(1).await;
    let mut reader = f.client(BROWSER).await;
    let (id, snapshot) = subscribe(
        &mut reader,
        1,
        query_value(&f.fingerprint, Some((0, COMPONENT))),
    )
    .await;
    let snapshot = protocol::into_tuple(snapshot).unwrap();
    assert_eq!(snapshot[1], Value::List(vec![]));
    assert_eq!(
        writer
            .set(entity, &f.fingerprint, vec![0x81, 1], None)
            .await
            .kind,
        Kind::Reply
    );
    assert_eq!(
        change(&mut reader, id, 1).await,
        lists(vec![row(entity, Some(1))], vec![], vec![])
    );
    writer
        .set(entity, &f.fingerprint, vec![0x81, 2], None)
        .await;
    assert_eq!(
        change(&mut reader, id, 2).await,
        lists(vec![], vec![], vec![row(entity, Some(2))])
    );
    // Same encoded value and rejected writes must not create spurious value updates.
    writer
        .set(entity, &f.fingerprint, vec![0x81, 2], None)
        .await;
    let invalid = writer.set(entity, &f.fingerprint, vec![0xff], None).await;
    assert_eq!(writer.error(&invalid), "value_error");
    let removed = writer
        .call(
            Some(1),
            op::REMOVE_COMPONENT,
            types(vec![primitive("u64"), text(), text(), option_type(bytes())]),
            tuple(vec![
                Value::U64(entity),
                Value::String(COMPONENT.into()),
                Value::String(f.fingerprint.clone()),
                protocol::optional(None),
            ]),
        )
        .await;
    assert_eq!(removed.kind, Kind::Reply);
    assert_eq!(
        change(&mut reader, id, 3).await,
        lists(vec![], vec![entity], vec![])
    );
    writer
        .set(entity, &f.fingerprint, vec![0x81, 3], None)
        .await;
    assert_eq!(
        change(&mut reader, id, 4).await,
        lists(vec![row(entity, Some(3))], vec![], vec![])
    );
    writer
        .call(
            Some(1),
            op::DELETE_ENTITY,
            types(vec![primitive("u64")]),
            tuple(vec![Value::U64(entity)]),
        )
        .await;
    assert_eq!(
        change(&mut reader, id, 5).await,
        lists(vec![], vec![entity], vec![])
    );
    assert!(unsubscribe(&mut reader, 1, id).await);
    assert!(!unsubscribe(&mut reader, 1, id).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_snapshot_and_writes_neither_lose_nor_duplicate_updates() {
    let f = Fixture::new(ServerConfig {
        output_queue: 64,
        subscription_queue: 64,
        ..Default::default()
    })
    .await;
    let mut writer = f.client(NATIVE).await;
    let entity = writer.create(1).await;
    writer
        .set(entity, &f.fingerprint, vec![0x81, 0], None)
        .await;
    let mut reader = f.client(BROWSER).await;
    let query = query_value(&f.fingerprint, None);
    let fingerprint = &f.fingerprint;
    let consume = async {
        let (id, snapshot) = subscribe(&mut reader, 1, query).await;
        let snapshot = protocol::into_tuple(snapshot).unwrap();
        let rows = protocol::into_list(snapshot[1].clone()).unwrap();
        let mut current = (0..=20)
            .find(|v| rows == vec![row(entity, Some(*v))])
            .unwrap();
        let mut sequence = 0;
        while current < 20 {
            current += 1;
            sequence += 1;
            assert_eq!(
                change(&mut reader, id, sequence).await,
                lists(vec![], vec![], vec![row(entity, Some(current))])
            );
        }
        assert!(unsubscribe(&mut reader, 1, id).await);
    };
    let produce = async {
        for value in 1..=20 {
            assert_eq!(
                writer
                    .set(entity, fingerprint, vec![0x81, value], None)
                    .await
                    .kind,
                Kind::Reply
            );
        }
    };
    tokio::join!(consume, produce);
}

#[tokio::test]
async fn plugin_loss_changes_availability_without_removing_structural_membership() {
    let f = Fixture::new(ServerConfig::default()).await;
    let mut owner = f.client(NATIVE).await;
    let entity = owner.create(1).await;
    owner
        .call(
            Some(1),
            op::ATTACH_BEHAVIOUR,
            types(vec![primitive("u64"), text()]),
            tuple(vec![Value::U64(entity), Value::String(DEVICE.into())]),
        )
        .await;
    assert_eq!(owner.register().await.kind, Kind::Reply);
    let mut reader = f.client(BROWSER).await;
    let (query_id, _) = subscribe(
        &mut reader,
        1,
        query_value(&f.fingerprint, Some((2, "test:wire@1.0.0/sensor"))),
    )
    .await;
    let reply = reader
        .call(
            Some(1),
            op::SUBSCRIBE_INSTANCES,
            types(vec![]),
            tuple(vec![]),
        )
        .await;
    let fields = protocol::into_tuple(reader.decode(
        &reply,
        protocol::subscription_snapshot_type(protocol::instances_type()),
    ))
    .unwrap();
    let instance_id = protocol::u64_value(fields.first().cloned()).unwrap();
    let snapshot = protocol::into_tuple(fields[2].clone()).unwrap();
    assert_eq!(
        snapshot[0],
        Value::List(vec![tuple(vec![
            Value::U64(entity),
            Value::String(DEVICE.into()),
            Value::U8(2)
        ])])
    );
    owner.socket.close(None).await.unwrap();
    let update = reader.receive().await;
    assert_eq!(update.operation, op::INSTANCES_CHANGED);
    let fields = protocol::into_tuple(reader.decode(
        &update,
        protocol::subscription_snapshot_type(protocol::instances_type()),
    ))
    .unwrap();
    assert_eq!(fields[..2], [Value::U64(instance_id), Value::U64(1)]);
    let snapshot = protocol::into_tuple(fields[2].clone()).unwrap();
    assert_eq!(
        snapshot[0],
        Value::List(vec![tuple(vec![
            Value::U64(entity),
            Value::String(DEVICE.into()),
            Value::U8(1)
        ])])
    );
    let mut replacement = f.client(NATIVE).await;
    assert_eq!(replacement.register().await.kind, Kind::Reply);
    assert_eq!(reader.receive().await.operation, op::INSTANCES_CHANGED);
    // If availability had produced a membership change, it would precede this acknowledgement.
    assert!(unsubscribe(&mut reader, 1, query_id).await);
    assert!(reader.notifications.is_empty());
    assert!(unsubscribe(&mut reader, 1, instance_id).await);
}

#[tokio::test]
async fn subscriptions_are_session_world_scoped_and_reconnect_starts_from_a_new_snapshot() {
    let f = Fixture::new(ServerConfig {
        subscriptions_per_session: 1,
        ..Default::default()
    })
    .await;
    let mut reader = f.client(BROWSER).await;
    let (id, _) = subscribe(&mut reader, 1, query_value(&f.fingerprint, None)).await;
    let refused = reader
        .call(
            Some(1),
            op::SUBSCRIBE_INSTANCES,
            types(vec![]),
            tuple(vec![]),
        )
        .await;
    assert_eq!(reader.error(&refused), "subscription_limit");
    let mut other = f.client(OTHER).await;
    assert!(!unsubscribe(&mut other, 2, id).await);
    let forbidden = other
        .call(
            Some(1),
            op::SUBSCRIBE_QUERY,
            protocol::query_type(),
            query_value(&f.fingerprint, None),
        )
        .await;
    assert_eq!(other.error(&forbidden), "world_forbidden");
    other.create(2).await;
    let mut writer = f.client(NATIVE).await;
    let entity = writer.create(1).await;
    assert_eq!(
        change(&mut reader, id, 1).await,
        lists(vec![row(entity, None)], vec![], vec![])
    );
    reader.socket.close(None).await.unwrap();
    let mut reader = f.client(BROWSER).await;
    // Even an identical numeric ID belongs to the old session and cannot be cancelled here.
    assert!(!unsubscribe(&mut reader, 1, id).await);
    let (fresh, snapshot) = subscribe(&mut reader, 1, query_value(&f.fingerprint, None)).await;
    assert_eq!(
        protocol::into_tuple(snapshot).unwrap()[1],
        Value::List(vec![row(entity, None)])
    );
    assert!(reader.notifications.is_empty());
    assert!(unsubscribe(&mut reader, 1, fresh).await);
    writer.create(1).await;
    // A reply after the mutation fences the assertion without timing-based sleeps.
    reader
        .call(None, op::WORLDS, types(vec![]), tuple(vec![]))
        .await;
    assert!(reader.notifications.is_empty());
}

#[tokio::test]
async fn query_result_overflow_ends_subscription_and_a_fresh_snapshot_can_resync() {
    let f = Fixture::new(ServerConfig {
        max_query_results: 1,
        ..Default::default()
    })
    .await;
    let mut reader = f.client(BROWSER).await;
    let (id, _) = subscribe(&mut reader, 1, query_value(&f.fingerprint, None)).await;
    let mut writer = f.client(NATIVE).await;
    writer.create(1).await;
    change(&mut reader, id, 1).await;
    let second = writer.create(1).await;
    let ended = reader.receive().await;
    assert_eq!(ended.operation, op::SUBSCRIPTION_ENDED);
    let fields =
        protocol::into_tuple(reader.decode(&ended, protocol::subscription_ended_type())).unwrap();
    assert_eq!(fields[0], Value::U64(id));
    assert_eq!(fields[2], Value::String("resync_required".into()));
    assert_eq!(fields[3], Value::String("observation_limit".into()));
    assert!(!unsubscribe(&mut reader, 1, id).await);
    writer
        .call(
            Some(1),
            op::DELETE_ENTITY,
            types(vec![primitive("u64")]),
            tuple(vec![Value::U64(second)]),
        )
        .await;
    let (_, snapshot) = subscribe(&mut reader, 1, query_value(&f.fingerprint, None)).await;
    assert_eq!(
        protocol::into_list(protocol::into_tuple(snapshot).unwrap()[1].clone())
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn relationship_path_subscriptions_react_to_target_changes_and_edge_deletion() {
    let f = Fixture::new(ServerConfig::default()).await;
    let mut writer = f.client(NATIVE).await;
    let root = writer.create(1).await;
    let target = writer.create(1).await;
    let mut query = protocol::into_tuple(query_value(&f.fingerprint, None)).unwrap();
    let mut target_filter = protocol::into_tuple(empty_filter()).unwrap();
    target_filter[0] = Value::List(vec![tuple(vec![
        Value::U8(0),
        Value::String(COMPONENT.into()),
    ])]);
    query[2] = Value::List(vec![tuple(vec![
        Value::List(vec![tuple(vec![
            Value::String("test:wire@1.0.0/link".into()),
            Value::Bool(false),
        ])]),
        tuple(target_filter),
    ])]);
    let mut reader = f.client(BROWSER).await;
    let (id, _) = subscribe(&mut reader, 1, tuple(query)).await;
    writer
        .call(
            Some(1),
            op::RELATIONSHIP,
            types(vec![
                primitive("u8"),
                primitive("u64"),
                text(),
                primitive("u64"),
            ]),
            tuple(vec![
                Value::U8(0),
                Value::U64(root),
                Value::String("test:wire@1.0.0/link".into()),
                Value::U64(target),
            ]),
        )
        .await;
    writer
        .set(target, &f.fingerprint, vec![0x81, 1], None)
        .await;
    assert_eq!(
        change(&mut reader, id, 1).await,
        lists(vec![row(root, None)], vec![], vec![])
    );
    writer
        .call(
            Some(1),
            op::DELETE_ENTITY,
            types(vec![primitive("u64")]),
            tuple(vec![Value::U64(target)]),
        )
        .await;
    assert_eq!(
        change(&mut reader, id, 2).await,
        lists(vec![], vec![root], vec![])
    );
}
