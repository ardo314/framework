//! Public operations without convenience wrappers are exercised through the SDK's raw API.
use super::runtime;
use framework_sdk::{Capability, Client, LifecycleAction, RemoteWorld, Value, ValueType, protocol};
use protocol::{bytes, list, op, option_type, primitive, text, tuple, types};
const TOKEN: &str = "rust-contract-native-credential-00000001";
const SOURCE: &str = "package test:contract@1.0.0; component counter { value: u64 } relationship parent; interface base { read: func() -> u64; } behaviour device implements base; service worker implements base; system processing;";
const PREFIX: &str = "test:contract@1.0.0/";
const CAPS: &[Capability] = &[
    Capability::Read,
    Capability::Write,
    Capability::InstallSchema,
    Capability::Execute,
    Capability::Lifecycle,
    Capability::Invoke,
];

#[tokio::test]
async fn metadata_pages_cross_snapshot_limit_and_observe_current_range() {
    use framework_sdk::{BrowseKind, BrowseRequest, Diagnostic};
    let mut runtime = runtime::Runtime::start(
        &[SOURCE],
        2,
        vec![runtime::grant(TOKEN, "native", &[1, 2], CAPS)],
        serde_json::json!({"max_query_results": 4}),
    )
    .await
    .unwrap();
    let (client, mut diagnostics) = Client::connect(&runtime.url, TOKEN, CAPS, Default::default())
        .await
        .unwrap();
    let world = client.world(1).await.unwrap();
    let other = client.world(2).await.unwrap();
    let mut entities = Vec::new();
    for _ in 0..12 {
        entities.push(world.create_entity().await.unwrap());
    }
    let mut request = BrowseRequest::new(BrowseKind::Entity);
    let first = world.browse(&request).await.unwrap();
    assert_eq!(first.rows.len(), 4);
    request.after = first.next.clone();
    world.delete_entity(entities[0]).await.unwrap();
    let second = world.browse(&request).await.unwrap();
    assert_eq!(
        second.rows.iter().map(|r| r.key.id).collect::<Vec<_>>(),
        vec![5, 6, 7, 8]
    );
    request.after = second.next;
    assert_eq!(world.browse(&request).await.unwrap().rows.len(), 4);
    assert!(
        other
            .browse(&BrowseRequest::new(BrowseKind::Entity))
            .await
            .unwrap()
            .rows
            .is_empty()
    );
    let mut attached = BrowseRequest::new(BrowseKind::Component);
    attached.entity = Some(entities[1]);
    assert!(other.browse(&attached).await.is_err());
    let mut feed = world.subscribe_browse(&attached).await.unwrap();
    assert!(feed.current().unwrap().rows.is_empty());
    world
        .set_dynamic(
            entities[1],
            &format!("{PREFIX}counter"),
            &Value::Record(std::collections::BTreeMap::from([(
                "value".into(),
                Value::U64(u64::MAX),
            )])),
            None,
        )
        .await
        .unwrap();
    let updated = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(Diagnostic::Notification(note)) = diagnostics.recv().await {
                if let Some(page) = feed.decode(&note).unwrap() {
                    break page.clone();
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(updated.rows[0].key.type_id, format!("{PREFIX}counter"));
    world.delete_entity(entities[1]).await.unwrap();
    let deleted = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(Diagnostic::Notification(note)) = diagnostics.recv().await {
                if let Some(page) = feed.decode(&note).unwrap() {
                    break page.clone();
                }
            }
        }
    })
    .await
    .unwrap();
    assert!(!deleted.exists);
    feed.unsubscribe().await.unwrap();
    client.close().await;
    runtime.stop().await.unwrap();
}
async fn raw(
    world: &RemoteWorld,
    operation: u16,
    shape: ValueType,
    body: Value,
    result: ValueType,
) -> Value {
    let reply = world.request_raw(operation, &shape, &body).await.unwrap();
    protocol::Protocol::new(1024 * 1024)
        .unwrap()
        .decode_body(&result, &reply.body)
        .unwrap()
}
async fn singleton(world: &RemoteWorld, operation: u16, kind: u8, id: &str) -> Value {
    raw(
        world,
        operation,
        types(vec![primitive("u8"), text()]),
        tuple(vec![Value::U8(kind), Value::String(id.into())]),
        if operation == op::DECLARE_SINGLETON {
            types(vec![])
        } else {
            primitive("bool")
        },
    )
    .await
}
async fn relationship(world: &RemoteWorld, action: u8, source: u64, target: u64) -> Value {
    raw(
        world,
        op::RELATIONSHIP,
        types(vec![
            primitive("u8"),
            primitive("u64"),
            text(),
            primitive("u64"),
        ]),
        tuple(vec![
            Value::U8(action),
            Value::U64(source),
            Value::String(format!("{PREFIX}parent")),
            Value::U64(target),
        ]),
        if action == 2 {
            list(types(vec![primitive("u64"), text(), primitive("u64")]))
        } else {
            primitive("bool")
        },
    )
    .await
}
#[tokio::test]
async fn schema_installation_world_operations_and_capability_errors_follow_runtime_contract() {
    let mut runtime = runtime::Runtime::start(
        &[SOURCE],
        2,
        vec![runtime::grant(TOKEN, "native", &[1, 2], CAPS)],
        serde_json::json!({}),
    )
    .await
    .unwrap();
    let (client, mut diagnostics) = Client::connect(&runtime.url, TOKEN, CAPS, Default::default())
        .await
        .unwrap();
    // Keep diagnostics draining: this test intentionally generates many lifecycle changes.
    let drain = tokio::spawn(async move { while diagnostics.recv().await.is_some() {} });
    assert_eq!(client.worlds(), &[1, 2]);
    let world = client.world(1).await.unwrap();
    let other = client.world(2).await.unwrap();
    assert!(matches!(
        client.world(3).await,
        Err(framework_sdk::Error::Context)
    ));
    let extra = "// stripped comment\npackage test:extra@1.0.0; component label { text: string }";
    for _ in 0..2 {
        assert_eq!(
            raw(
                &world,
                op::INSTALL,
                types(vec![list(text())]),
                tuple(vec![Value::List(vec![Value::String(extra.into())])]),
                types(vec![])
            )
            .await,
            tuple(vec![])
        );
    }
    let rows_type = list(types(vec![text(), text(), bytes()]));
    let sources = raw(
        &world,
        op::SCHEMA_SOURCES,
        types(vec![]),
        tuple(vec![]),
        rows_type.clone(),
    )
    .await;
    let source_rows = protocol::into_list(sources).unwrap();
    assert_eq!(source_rows.len(), 2);
    assert!(source_rows.iter().any(|row| matches!(row, Value::Tuple(fields) if fields[0] == Value::String("test:extra@1.0.0".into()) && matches!(&fields[2], Value::Bytes(data) if !String::from_utf8_lossy(data).contains("stripped comment")))));
    let bad = world
        .request_raw(
            op::INSTALL,
            &types(vec![list(text())]),
            &tuple(vec![Value::List(vec![
                Value::String("package test:rollback@1.0.0; component good;".into()),
                Value::String("invalid schema".into()),
            ])]),
        )
        .await;
    assert!(matches!(bad, Err(framework_sdk::Error::Remote { .. })));
    assert_eq!(
        protocol::into_list(
            raw(&world, op::SCHEMAS, types(vec![]), tuple(vec![]), rows_type).await
        )
        .unwrap()
        .len(),
        2
    );
    assert_eq!(other.reflection().unwrap().len(), 1);
    let a = world.create_entity().await.unwrap();
    let b = world.create_entity().await.unwrap();
    assert!(matches!(
        other.check_entity(a),
        Err(framework_sdk::Error::Context)
    ));
    let id = a.id().to_u64();
    let target = b.id().to_u64();
    assert_eq!(relationship(&world, 0, id, target).await, Value::Bool(true));
    assert_eq!(
        relationship(&world, 0, id, target).await,
        Value::Bool(false)
    );
    assert_eq!(
        relationship(&world, 2, id, target).await,
        Value::List(vec![tuple(vec![
            Value::U64(id),
            Value::String(format!("{PREFIX}parent")),
            Value::U64(target)
        ])])
    );
    let counter = format!("{PREFIX}counter");
    world
        .set_dynamic(
            a,
            &counter,
            &Value::Record(std::collections::BTreeMap::from([(
                "value".into(),
                Value::U64(9),
            )])),
            None,
        )
        .await
        .unwrap();
    // Graph paths and optional projections must use the runtime's structural query semantics.
    let filter = |entities: Option<Vec<Value>>| {
        tuple(vec![
            Value::List(vec![]),
            Value::List(vec![]),
            Value::List(vec![]),
            protocol::optional(entities.map(Value::List)),
        ])
    };
    let fingerprint = world.reflection().unwrap()[0].fingerprint().to_owned();
    for (incoming, root, endpoint) in [(false, id, target), (true, target, id)] {
        let query = tuple(vec![
            filter(None),
            Value::List(vec![tuple(vec![
                Value::String(counter.clone()),
                Value::String(fingerprint.clone()),
            ])]),
            Value::List(vec![tuple(vec![
                Value::List(vec![tuple(vec![
                    Value::String(format!("{PREFIX}parent")),
                    Value::Bool(incoming),
                ])]),
                filter(Some(vec![Value::U64(endpoint)])),
            ])]),
        ]);
        let result = raw(
            &world,
            op::QUERY,
            protocol::query_type(),
            query,
            protocol::query_result_type(),
        )
        .await;
        let fields = protocol::into_tuple(result).unwrap();
        let rows = protocol::into_list(fields[1].clone()).unwrap();
        assert_eq!(rows.len(), 1);
        let row = protocol::into_tuple(rows[0].clone()).unwrap();
        assert_eq!(row[0], Value::U64(root));
        let cells = protocol::into_list(row[1].clone()).unwrap();
        assert!(matches!(&cells[0], Value::Option(value) if value.is_some() != incoming));
    }
    let read = raw(
        &world,
        op::GET_COMPONENT,
        types(vec![primitive("u64"), text(), text()]),
        tuple(vec![
            Value::U64(id),
            Value::String(counter.clone()),
            Value::String(fingerprint.clone()),
        ]),
        types(vec![option_type(bytes()), bytes()]),
    )
    .await;
    let read = protocol::into_tuple(read).unwrap();
    assert!(matches!(&read[0], Value::Option(Some(_))));
    for (expected, token) in [(true, Some(read[1].clone())), (false, None)] {
        assert_eq!(
            raw(
                &world,
                op::REMOVE_COMPONENT,
                types(vec![primitive("u64"), text(), text(), option_type(bytes())]),
                tuple(vec![
                    Value::U64(id),
                    Value::String(counter.clone()),
                    Value::String(fingerprint.clone()),
                    protocol::optional(token)
                ]),
                primitive("bool")
            )
            .await,
            Value::Bool(expected)
        );
    }
    assert_eq!(relationship(&world, 1, id, target).await, Value::Bool(true));
    assert_eq!(
        relationship(&world, 1, id, target).await,
        Value::Bool(false)
    );
    let device = format!("{PREFIX}device");
    world.attach(a, &device).await.unwrap();
    for expected in [true, false] {
        assert_eq!(
            raw(
                &world,
                op::DETACH_BEHAVIOUR,
                types(vec![primitive("u64"), text()]),
                tuple(vec![Value::U64(id), Value::String(device.clone())]),
                primitive("bool")
            )
            .await,
            Value::Bool(expected)
        );
    }
    for (kind, name) in [(0, "worker"), (1, "processing")] {
        let concrete = format!("{PREFIX}{name}");
        singleton(&world, op::DECLARE_SINGLETON, kind, &concrete).await;
        let instances = raw(
            &world,
            op::INSTANCES,
            types(vec![option_type(primitive("u64"))]),
            tuple(vec![protocol::optional(None)]),
            protocol::instances_type(),
        )
        .await;
        let fields = protocol::into_tuple(instances).unwrap();
        assert_eq!(
            fields[usize::from(kind) + 1],
            Value::List(vec![tuple(vec![
                Value::String(concrete.clone()),
                Value::U8(1)
            ])])
        );
        assert_eq!(
            singleton(&world, op::REMOVE_SINGLETON, kind, &concrete).await,
            Value::Bool(true)
        );
        assert_eq!(
            singleton(&world, op::REMOVE_SINGLETON, kind, &concrete).await,
            Value::Bool(false)
        );
    }
    let snapshot = raw(
        &world,
        op::SUBSCRIBE_INSTANCES,
        types(vec![]),
        tuple(vec![]),
        protocol::subscription_snapshot_type(protocol::instances_type()),
    )
    .await;
    let snapshot = protocol::into_tuple(snapshot).unwrap();
    assert_eq!(snapshot[1], Value::U64(0));
    for expected in [true, false] {
        assert_eq!(
            raw(
                &world,
                op::UNSUBSCRIBE,
                types(vec![primitive("u64")]),
                tuple(vec![snapshot[0].clone()]),
                primitive("bool")
            )
            .await,
            Value::Bool(expected)
        );
    }
    world.delete_entity(a).await.unwrap();
    assert!(world.delete_entity(a).await.is_err());
    world.delete_entity(b).await.unwrap();
    let (reader, _events) =
        Client::connect(&runtime.url, TOKEN, &[Capability::Read], Default::default())
            .await
            .unwrap();
    let read = reader.world(1).await.unwrap();
    assert!(
        matches!(read.create_entity().await, Err(framework_sdk::Error::Remote { code, .. }) if code == "forbidden")
    );
    assert!(
        matches!(read.lifecycle(LifecycleAction::Start).await, Err(framework_sdk::Error::Remote { code, .. }) if code == "forbidden")
    );
    assert!(
        Client::connect(
            &runtime.url,
            "invalid-credential",
            &[Capability::Read],
            Default::default()
        )
        .await
        .is_err()
    );
    reader.close().await;
    client.close().await;
    drain.abort();
    assert!(drain.await.unwrap_err().is_cancelled());
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn durable_blob_http_contract_checks_integrity_ranges_and_session_world_authority() {
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut runtime = runtime::Runtime::start(
        &[SOURCE],
        2,
        vec![runtime::grant(TOKEN, "native", &[1, 2], CAPS)],
        serde_json::json!({}),
    )
    .await
    .unwrap();
    let (client, _events) = Client::connect(&runtime.url, TOKEN, CAPS, Default::default())
        .await
        .unwrap();
    let content = b"standalone runtime durable bytes";
    runtime::upload_blob(&runtime.url, client.session_id(), 1, content)
        .await
        .unwrap();
    fn hex(bytes: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        bytes
            .iter()
            .flat_map(|b| {
                [
                    char::from(HEX[usize::from(b >> 4)]),
                    char::from(HEX[usize::from(b & 15)]),
                ]
            })
            .collect()
    }
    let digest = hex(&Sha256::digest(content));
    let session = hex(client.session_id());
    let address = runtime
        .url
        .strip_prefix("ws://")
        .or_else(|| runtime.url.strip_prefix("http://"))
        .unwrap()
        .split('/')
        .next()
        .unwrap();
    for (world, credential, range, status, expected) in [
        (1, session.as_str(), "", 200, Some(content.as_slice())),
        (
            1,
            session.as_str(),
            "Range: bytes=2-8\r\n",
            206,
            Some(&content[2..9]),
        ),
        (1, session.as_str(), "Range: bytes=1000-1001\r\n", 416, None),
        (2, session.as_str(), "", 404, None),
        (1, "00", "", 401, None),
    ] {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
            socket.write_all(format!("GET /v1/blobs/{world}/{digest} HTTP/1.1\r\nHost: {address}\r\nx-framework-session: {credential}\r\n{range}Connection: close\r\n\r\n").as_bytes()).await.unwrap();
            let mut response = Vec::new();
            socket.read_to_end(&mut response).await.unwrap();
            if response.starts_with(b"HTTP/1.1 429 ") && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                continue;
            }
            assert!(
                response.starts_with(format!("HTTP/1.1 {status} ").as_bytes()),
                "{}",
                String::from_utf8_lossy(&response)
            );
            if let Some(bytes) = expected {
                let offset = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                assert_eq!(&response[offset..], bytes);
            }
            break;
        }
    }
    client.close().await;
    runtime.stop().await.unwrap();
}
