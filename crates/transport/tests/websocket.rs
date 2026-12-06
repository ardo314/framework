use framework_runtime_core::{Value, WorldStore};
use framework_schema::{SchemaSource, ValueType, compile_packages};
use framework_transport::{
    Capability, CredentialGrant, ParticipantKind, Server, ServerConfig,
    protocol::{
        self, Envelope, Kind, Protocol, bytes, list, op, option_type, primitive, text, tuple, types,
    },
};
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

const NATIVE: &str = "test-native-token-not-a-real-secret-000001";
const BROWSER: &str = "test-browser-token-not-a-real-secret-00001";
const OTHER: &str = "test-other-world-token-not-a-real-secret-01";
const SCHEMA: &str = "package test:wire@1.0.0; component counter { value: u64 } interface sensor; behaviour device implements sensor; service worker; system tick; relationship link;";
const COMPONENT: &str = "test:wire@1.0.0/counter";
const DEVICE: &str = "test:wire@1.0.0/device";

struct Fixture {
    server: Server,
    task: JoinHandle<()>,
    url: String,
    fingerprint: String,
}
impl Fixture {
    async fn new(config: ServerConfig) -> Self {
        let schemas = compile_packages(&[SchemaSource {
            name: "wire.framework",
            text: SCHEMA,
        }])
        .unwrap();
        let fingerprint = schemas.packages()[0].fingerprint().to_owned();
        let mut store = WorldStore::new().unwrap();
        let a = store.create_world().unwrap();
        let b = store.create_world().unwrap();
        store
            .world_mut(a)
            .unwrap()
            .install_packages(&schemas)
            .unwrap();
        store
            .world_mut(b)
            .unwrap()
            .install_packages(&schemas)
            .unwrap();
        let grants = vec![
            CredentialGrant::new(
                NATIVE,
                ParticipantKind::Native,
                [a],
                [
                    Capability::Read,
                    Capability::Write,
                    Capability::InstallSchema,
                    Capability::Execute,
                    Capability::Lifecycle,
                ],
            )
            .unwrap(),
            CredentialGrant::new(
                BROWSER,
                ParticipantKind::Browser,
                [a],
                [Capability::Read, Capability::Write],
            )
            .unwrap(),
            CredentialGrant::new(
                OTHER,
                ParticipantKind::Native,
                [b],
                [Capability::Read, Capability::Write],
            )
            .unwrap(),
        ];
        let server = Server::new(store, grants, config).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = server.router();
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            server,
            task,
            url: format!("ws://{address}/v1/ws"),
            fingerprint,
        }
    }
    async fn client(&self, token: &str) -> Client {
        Client::connect(&self.url, token, None).await
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.shutdown();
        self.task.abort();
    }
}

struct Client {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    protocol: Protocol,
    id: u64,
    hello: Value,
    notifications: Vec<Envelope>,
}
impl Client {
    async fn connect(url: &str, token: &str, origin: Option<&str>) -> Self {
        let mut request = url.into_client_request().unwrap();
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().unwrap());
        }
        let (socket, _) = connect_async(request).await.unwrap();
        let mut client = Self {
            socket,
            protocol: Protocol::new(16 * 1024 * 1024).unwrap(),
            id: 0,
            hello: tuple(vec![]),
            notifications: Vec::new(),
        };
        let response = client
            .call(
                None,
                op::HELLO,
                types(vec![
                    text(),
                    list(primitive("u16")),
                    list(text()),
                    list(primitive("u8")),
                ]),
                tuple(vec![
                    Value::String(token.into()),
                    Value::List(vec![Value::U16(1)]),
                    Value::List(vec![Value::String(protocol::VALUE_PROFILE.into())]),
                    Value::List((0..=4).map(Value::U8).collect()),
                ]),
            )
            .await;
        assert_eq!(response.kind, Kind::Reply, "{response:?}");
        client.hello = client.decode(
            &response,
            types(vec![
                bytes(),
                list(primitive("u8")),
                list(primitive("u64")),
                primitive("u32"),
                primitive("u16"),
                text(),
            ]),
        );
        client
    }
    async fn receive(&mut self) -> Envelope {
        loop {
            let incoming = timeout(Duration::from_secs(5), self.socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match incoming {
                Message::Binary(bytes) => return self.protocol.decode(&bytes).unwrap(),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("unexpected frame: {other:?}"),
            }
        }
    }
    async fn call(
        &mut self,
        world: Option<u64>,
        operation: u16,
        shape: ValueType,
        value: Value,
    ) -> Envelope {
        self.id += 1;
        let request = self
            .protocol
            .request(self.id, world, operation, &shape, &value)
            .unwrap();
        self.socket
            .send(Message::Binary(
                self.protocol.encode(&request).unwrap().into(),
            ))
            .await
            .unwrap();
        loop {
            let reply = self.receive().await;
            if reply.kind == Kind::Notification {
                self.notifications.push(reply);
            } else {
                assert_eq!(reply.id, self.id);
                assert_eq!(reply.world, world);
                return reply;
            }
        }
    }
    fn decode(&self, envelope: &Envelope, shape: ValueType) -> Value {
        self.protocol.decode_body(&shape, &envelope.body).unwrap()
    }
    fn error(&self, envelope: &Envelope) -> String {
        assert_eq!(envelope.kind, Kind::Error);
        let mut body = protocol::into_tuple(self.decode(envelope, types(vec![text(), text()])))
            .unwrap()
            .into_iter();
        protocol::text_value(body.next()).unwrap()
    }
    async fn create(&mut self, world: u64) -> u64 {
        let response = self
            .call(Some(world), op::CREATE_ENTITY, types(vec![]), tuple(vec![]))
            .await;
        assert_eq!(response.kind, Kind::Reply);
        protocol::u64_value(Some(self.decode(&response, primitive("u64")))).unwrap()
    }
    async fn get(&mut self, entity: u64, fingerprint: &str) -> (Option<Vec<u8>>, Vec<u8>) {
        let response = self
            .call(
                Some(1),
                op::GET_COMPONENT,
                types(vec![primitive("u64"), text(), text()]),
                tuple(vec![
                    Value::U64(entity),
                    Value::String(COMPONENT.into()),
                    Value::String(fingerprint.into()),
                ]),
            )
            .await;
        assert_eq!(response.kind, Kind::Reply);
        let mut values = protocol::into_tuple(
            self.decode(&response, types(vec![option_type(bytes()), bytes()])),
        )
        .unwrap()
        .into_iter();
        let Value::Option(value) = values.next().unwrap() else {
            panic!("optional payload")
        };
        (
            value.map(|v| protocol::bytes_value(Some(*v)).unwrap()),
            protocol::bytes_value(values.next()).unwrap(),
        )
    }
    async fn set(
        &mut self,
        entity: u64,
        fingerprint: &str,
        value: Vec<u8>,
        expected: Option<Vec<u8>>,
    ) -> Envelope {
        self.call(
            Some(1),
            op::SET_COMPONENT,
            types(vec![
                primitive("u64"),
                text(),
                text(),
                bytes(),
                option_type(bytes()),
            ]),
            tuple(vec![
                Value::U64(entity),
                Value::String(COMPONENT.into()),
                Value::String(fingerprint.into()),
                Value::Bytes(value),
                protocol::optional(expected.map(Value::Bytes)),
            ]),
        )
        .await
    }
    async fn register(&mut self) -> Envelope {
        self.call(
            Some(1),
            op::REGISTER,
            types(vec![text()]),
            tuple(vec![Value::String(DEVICE.into())]),
        )
        .await
    }
}

fn empty_filter() -> Value {
    tuple(vec![
        Value::List(vec![]),
        Value::List(vec![]),
        Value::List(vec![]),
        protocol::optional(None),
    ])
}

fn instances_type() -> ValueType {
    types(vec![
        list(types(vec![primitive("u64"), text(), primitive("u8")])),
        list(types(vec![text(), primitive("u8")])),
        list(types(vec![text(), primitive("u8")])),
        list(types(vec![primitive("u8"), text()])),
    ])
}

#[tokio::test]
async fn authenticated_schema_state_query_and_conditional_writes_round_trip() {
    let fixture = Fixture::new(ServerConfig::default()).await;
    let mut client = fixture.client(NATIVE).await;
    let entity = client.create(1).await;
    let (absent, token) = client.get(entity, &fixture.fingerprint).await;
    assert_eq!(absent, None);
    assert_eq!(
        client
            .set(
                entity,
                &fixture.fingerprint,
                vec![0x81, 7],
                Some(token.clone())
            )
            .await
            .kind,
        Kind::Reply
    );
    let stale = client
        .set(entity, &fixture.fingerprint, vec![0x81, 8], Some(token))
        .await;
    assert_eq!(client.error(&stale), "revision_conflict");
    assert_eq!(
        client.get(entity, &fixture.fingerprint).await.0,
        Some(vec![0x81, 7])
    );
    let response = client
        .call(
            Some(1),
            op::QUERY,
            protocol::query_type(),
            tuple(vec![
                empty_filter(),
                Value::List(vec![tuple(vec![
                    Value::String(COMPONENT.into()),
                    Value::String(fixture.fingerprint.clone()),
                ])]),
                Value::List(vec![]),
            ]),
        )
        .await;
    assert_eq!(response.kind, Kind::Reply);
    let result = client.decode(
        &response,
        types(vec![
            list(types(vec![text(), text()])),
            list(types(vec![primitive("u64"), list(option_type(bytes()))])),
        ]),
    );
    let values = protocol::into_tuple(result).unwrap();
    assert_eq!(
        values[1],
        Value::List(vec![tuple(vec![
            Value::U64(entity),
            Value::List(vec![protocol::optional(Some(Value::Bytes(vec![0x81, 7])))])
        ])])
    );
    let schema = client
        .call(Some(1), op::SCHEMAS, types(vec![]), tuple(vec![]))
        .await;
    let packages =
        protocol::into_list(client.decode(&schema, list(types(vec![text(), text(), bytes()]))))
            .unwrap();
    assert_eq!(packages.len(), 1);
    let install = client
        .call(
            Some(1),
            op::INSTALL,
            types(vec![list(text())]),
            tuple(vec![Value::List(vec![Value::String(
                "package extra:types@1.0.0; component data;".into(),
            )])]),
        )
        .await;
    assert_eq!(install.kind, Kind::Reply);
    let bad_value = client
        .set(entity, &fixture.fingerprint, vec![0xf6], None)
        .await;
    assert_eq!(client.error(&bad_value), "value_error");
    assert_eq!(
        client.get(entity, &fixture.fingerprint).await.0,
        Some(vec![0x81, 7])
    );
    let mismatch = client
        .set(entity, "sha256:wrong", vec![0x81, 0], None)
        .await;
    assert_eq!(client.error(&mismatch), "fingerprint_mismatch");
}

#[tokio::test]
async fn grants_isolate_worlds_and_browser_permissions_are_enforced_on_raw_requests() {
    let fixture = Fixture::new(ServerConfig {
        allowed_origins: vec!["https://inspector.test".into()],
        ..Default::default()
    })
    .await;
    let mut browser = Client::connect(&fixture.url, BROWSER, Some("https://inspector.test")).await;
    browser.create(1).await;
    let denied = browser.register().await;
    assert_eq!(browser.error(&denied), "forbidden");
    let world = browser
        .call(Some(2), op::CREATE_ENTITY, types(vec![]), tuple(vec![]))
        .await;
    assert_eq!(browser.error(&world), "world_forbidden");
    let mut origin_native =
        Client::connect(&fixture.url, NATIVE, Some("https://inspector.test")).await;
    let denied = origin_native.register().await;
    assert_eq!(origin_native.error(&denied), "forbidden");
    let mut other = fixture.client(OTHER).await;
    assert_eq!(other.create(2).await, 1);
    let denied = other
        .call(Some(1), op::SCHEMAS, types(vec![]), tuple(vec![]))
        .await;
    assert_eq!(other.error(&denied), "world_forbidden");
    let mut request = fixture.url.clone().into_client_request().unwrap();
    request
        .headers_mut()
        .insert("origin", "https://evil.test".parse().unwrap());
    assert!(connect_async(request).await.is_err());
    assert!(
        CredentialGrant::new(BROWSER, ParticipantKind::Browser, [], [Capability::Execute]).is_err()
    );
}

#[tokio::test]
async fn reconnect_has_fresh_identity_releases_registrations_and_rejects_old_revision_handles() {
    let fixture = Fixture::new(ServerConfig::default()).await;
    let mut first = fixture.client(NATIVE).await;
    let entity = first.create(1).await;
    let token = first.get(entity, &fixture.fingerprint).await.1;
    assert_eq!(first.register().await.kind, Kind::Reply);
    let first_session = protocol::into_tuple(first.hello.clone()).unwrap()[0].clone();
    first.socket.close(None).await.unwrap();
    let _ = timeout(Duration::from_secs(5), first.socket.next())
        .await
        .unwrap();
    let mut second = fixture.client(NATIVE).await;
    assert_ne!(
        protocol::into_tuple(second.hello.clone()).unwrap()[0],
        first_session
    );
    assert_eq!(second.register().await.kind, Kind::Reply);
    let denied = second
        .set(entity, &fixture.fingerprint, vec![0x81, 1], Some(token))
        .await;
    assert_eq!(second.error(&denied), "revision_handle");
    assert_eq!(second.get(entity, &fixture.fingerprint).await.0, None);
    let mut contender = fixture.client(NATIVE).await;
    let denied = contender.register().await;
    assert_eq!(contender.error(&denied), "already_registered");
    assert_eq!(
        second
            .call(
                Some(1),
                op::UNREGISTER,
                types(vec![text()]),
                tuple(vec![Value::String(DEVICE.into())])
            )
            .await
            .kind,
        Kind::Reply
    );
    assert_eq!(contender.register().await.kind, Kind::Reply);
}

#[tokio::test]
async fn lifecycle_notifications_are_unsolicited_and_stale_acknowledgements_are_fenced() {
    let fixture = Fixture::new(ServerConfig::default()).await;
    let mut plugin = fixture.client(NATIVE).await;
    assert_eq!(plugin.register().await.kind, Kind::Reply);
    let mut controller = fixture.client(NATIVE).await;
    let started = controller
        .call(
            Some(1),
            op::LIFECYCLE,
            types(vec![primitive("u8")]),
            tuple(vec![Value::U8(1)]),
        )
        .await;
    assert_eq!(started.kind, Kind::Reply);
    let notification = plugin.receive().await;
    assert_eq!(notification.kind, Kind::Notification);
    assert_eq!(notification.id, 0);
    assert_eq!(notification.operation, op::LIFECYCLE_CHANGED);
    let fields = protocol::into_tuple(plugin.decode(
        &notification,
        types(vec![primitive("u8"), primitive("u64")]),
    ))
    .unwrap();
    assert_eq!(fields[0], Value::U8(1));
    let generation = protocol::u64_value(Some(fields[1].clone())).unwrap();
    let ack = plugin
        .call(
            Some(1),
            op::REPORT_LIFECYCLE,
            types(vec![primitive("u64"), primitive("u8"), text()]),
            tuple(vec![
                Value::U64(generation),
                Value::U8(1),
                Value::String("".into()),
            ]),
        )
        .await;
    assert_eq!(ack.kind, Kind::Reply);
    let failed = plugin
        .call(
            Some(1),
            op::REPORT_LIFECYCLE,
            types(vec![primitive("u64"), primitive("u8"), text()]),
            tuple(vec![
                Value::U64(generation),
                Value::U8(2),
                Value::String("driver unavailable".into()),
            ]),
        )
        .await;
    assert_eq!(failed.kind, Kind::Reply);
    let diagnostic = controller
        .call(
            Some(1),
            op::INSTANCES,
            types(vec![option_type(primitive("u64"))]),
            tuple(vec![protocol::optional(None)]),
        )
        .await;
    let diagnostics =
        protocol::into_tuple(controller.decode(&diagnostic, instances_type())).unwrap();
    assert_eq!(
        diagnostics[3],
        Value::List(vec![tuple(vec![
            Value::U8(2),
            Value::String("driver unavailable".into())
        ])])
    );
    controller
        .call(
            Some(1),
            op::LIFECYCLE,
            types(vec![primitive("u8")]),
            tuple(vec![Value::U8(2)]),
        )
        .await;
    let stale = plugin
        .call(
            Some(1),
            op::REPORT_LIFECYCLE,
            types(vec![primitive("u64"), primitive("u8"), text()]),
            tuple(vec![
                Value::U64(generation),
                Value::U8(1),
                Value::String("".into()),
            ]),
        )
        .await;
    assert_eq!(plugin.error(&stale), "stale_lifecycle");
}

#[tokio::test]
async fn handshake_protocol_and_input_bounds_fail_without_authenticated_state_changes() {
    let fixture = Fixture::new(ServerConfig {
        max_message_bytes: 4096,
        handshake_timeout: Duration::from_millis(100),
        ..Default::default()
    })
    .await;
    let (mut socket, _) = connect_async(&fixture.url).await.unwrap();
    let codec = Protocol::new(8192).unwrap();
    let request = codec
        .request(
            1,
            None,
            op::HELLO,
            &types(vec![
                text(),
                list(primitive("u16")),
                list(text()),
                list(primitive("u8")),
            ]),
            &tuple(vec![
                Value::String("invalid-credential-at-least-thirty-two-bytes".into()),
                Value::List(vec![Value::U16(1)]),
                Value::List(vec![Value::String(protocol::VALUE_PROFILE.into())]),
                Value::List(vec![]),
            ]),
        )
        .unwrap();
    socket
        .send(Message::Binary(codec.encode(&request).unwrap().into()))
        .await
        .unwrap();
    let Message::Binary(bytes) = timeout(Duration::from_secs(5), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
    else {
        panic!("error reply")
    };
    assert_eq!(codec.decode(&bytes).unwrap().kind, Kind::Error);
    let (mut idle, _) = connect_async(&fixture.url).await.unwrap();
    assert!(
        timeout(Duration::from_secs(5), idle.next())
            .await
            .unwrap()
            .is_none_or(|v| v.is_err() || matches!(v, Ok(Message::Close(_))))
    );
    let mut client = fixture.client(NATIVE).await;
    client
        .socket
        .send(Message::Binary(vec![0; 4097].into()))
        .await
        .unwrap();
    assert!(
        timeout(Duration::from_secs(5), client.socket.next())
            .await
            .unwrap()
            .is_none_or(|v| v.is_err() || matches!(v, Ok(Message::Close(_))))
    );
    let mut client = fixture.client(NATIVE).await;
    let entity = client.create(1).await;
    assert_eq!(entity, 1);
    let duplicate = client
        .protocol
        .request(
            client.id,
            Some(1),
            op::CREATE_ENTITY,
            &types(vec![]),
            &tuple(vec![]),
        )
        .unwrap();
    client
        .socket
        .send(Message::Binary(
            client.protocol.encode(&duplicate).unwrap().into(),
        ))
        .await
        .unwrap();
    let duplicate = client.receive().await;
    assert_eq!(client.error(&duplicate), "request_order");
    assert_eq!(client.create(1).await, 2);
}

#[tokio::test]
async fn revision_handle_and_query_result_limits_are_explicit() {
    let fixture = Fixture::new(ServerConfig {
        revision_handles: 1,
        max_query_results: 1,
        ..Default::default()
    })
    .await;
    let mut client = fixture.client(NATIVE).await;
    let a = client.create(1).await;
    let b = client.create(1).await;
    let old = client.get(a, &fixture.fingerprint).await.1;
    client.get(b, &fixture.fingerprint).await;
    let denied = client
        .set(a, &fixture.fingerprint, vec![0x81, 1], Some(old))
        .await;
    assert_eq!(client.error(&denied), "revision_handle");
    let response = client
        .call(
            Some(1),
            op::QUERY,
            protocol::query_type(),
            tuple(vec![
                empty_filter(),
                Value::List(vec![]),
                Value::List(vec![]),
            ]),
        )
        .await;
    assert_eq!(client.error(&response), "result_limit");
    let restricted = tuple(vec![
        Value::List(vec![]),
        Value::List(vec![]),
        Value::List(vec![]),
        protocol::optional(Some(Value::List(vec![Value::U64(999)]))),
    ]);
    let response = client
        .call(
            Some(1),
            op::QUERY,
            protocol::query_type(),
            tuple(vec![restricted, Value::List(vec![]), Value::List(vec![])]),
        )
        .await;
    assert_eq!(response.kind, Kind::Reply); // Deleted/missing local identities are absent, not errors.
}

#[tokio::test]
async fn attachments_singletons_relationship_paths_and_deletion_use_the_same_world_protocol() {
    let fixture = Fixture::new(ServerConfig::default()).await;
    let mut client = fixture.client(NATIVE).await;
    let a = client.create(1).await;
    let b = client.create(1).await;
    client
        .set(b, &fixture.fingerprint, vec![0x81, 9], None)
        .await;
    let attach = client
        .call(
            Some(1),
            op::ATTACH_BEHAVIOUR,
            types(vec![primitive("u64"), text()]),
            tuple(vec![Value::U64(a), Value::String(DEVICE.into())]),
        )
        .await;
    assert_eq!(attach.kind, Kind::Reply);
    let edge_shape = types(vec![
        primitive("u8"),
        primitive("u64"),
        text(),
        primitive("u64"),
    ]);
    let edge = |action| {
        tuple(vec![
            Value::U8(action),
            Value::U64(a),
            Value::String("test:wire@1.0.0/link".into()),
            Value::U64(b),
        ])
    };
    let response = client
        .call(Some(1), op::RELATIONSHIP, edge_shape.clone(), edge(0))
        .await;
    assert_eq!(
        client.decode(&response, primitive("bool")),
        Value::Bool(true)
    );
    let root = tuple(vec![
        Value::List(vec![tuple(vec![
            Value::U8(1),
            Value::String(DEVICE.into()),
        ])]),
        Value::List(vec![]),
        Value::List(vec![]),
        protocol::optional(None),
    ]);
    let target = tuple(vec![
        Value::List(vec![tuple(vec![
            Value::U8(0),
            Value::String(COMPONENT.into()),
        ])]),
        Value::List(vec![]),
        Value::List(vec![]),
        protocol::optional(None),
    ]);
    let path = tuple(vec![
        Value::List(vec![tuple(vec![
            Value::String("test:wire@1.0.0/link".into()),
            Value::Bool(false),
        ])]),
        target,
    ]);
    let query = client
        .call(
            Some(1),
            op::QUERY,
            protocol::query_type(),
            tuple(vec![root, Value::List(vec![]), Value::List(vec![path])]),
        )
        .await;
    let result = protocol::into_tuple(client.decode(
        &query,
        types(vec![
            list(types(vec![text(), text()])),
            list(types(vec![primitive("u64"), list(option_type(bytes()))])),
        ]),
    ))
    .unwrap();
    assert_eq!(
        result[1],
        Value::List(vec![tuple(vec![Value::U64(a), Value::List(vec![])])])
    );
    assert_eq!(client.register().await.kind, Kind::Reply);
    let instances = client
        .call(
            Some(1),
            op::INSTANCES,
            types(vec![option_type(primitive("u64"))]),
            tuple(vec![protocol::optional(Some(Value::U64(a)))]),
        )
        .await;
    let instances = protocol::into_tuple(client.decode(&instances, instances_type())).unwrap();
    assert_eq!(
        instances[0],
        Value::List(vec![tuple(vec![
            Value::U64(a),
            Value::String(DEVICE.into()),
            Value::U8(2)
        ])])
    );
    let detach_shape = types(vec![primitive("u64"), text()]);
    let detach = tuple(vec![Value::U64(a), Value::String(DEVICE.into())]);
    let denied = client
        .call(
            Some(1),
            op::DETACH_BEHAVIOUR,
            detach_shape.clone(),
            detach.clone(),
        )
        .await;
    assert_eq!(client.error(&denied), "in_use");
    client
        .call(
            Some(1),
            op::UNREGISTER,
            types(vec![text()]),
            tuple(vec![Value::String(DEVICE.into())]),
        )
        .await;
    let response = client
        .call(Some(1), op::DETACH_BEHAVIOUR, detach_shape, detach)
        .await;
    assert_eq!(
        client.decode(&response, primitive("bool")),
        Value::Bool(true)
    );
    for (kind, name) in [(0, "test:wire@1.0.0/worker"), (1, "test:wire@1.0.0/tick")] {
        let shape = types(vec![primitive("u8"), text()]);
        let args = tuple(vec![Value::U8(kind), Value::String(name.into())]);
        assert_eq!(
            client
                .call(Some(1), op::DECLARE_SINGLETON, shape.clone(), args.clone())
                .await
                .kind,
            Kind::Reply
        );
        let removed = client
            .call(Some(1), op::REMOVE_SINGLETON, shape, args)
            .await;
        assert_eq!(
            client.decode(&removed, primitive("bool")),
            Value::Bool(true)
        );
    }
    let edges = client
        .call(Some(1), op::RELATIONSHIP, edge_shape.clone(), edge(2))
        .await;
    assert_eq!(
        protocol::into_list(client.decode(
            &edges,
            list(types(vec![primitive("u64"), text(), primitive("u64")]))
        ))
        .unwrap()
        .len(),
        1
    );
    assert_eq!(
        client
            .call(
                Some(1),
                op::DELETE_ENTITY,
                types(vec![primitive("u64")]),
                tuple(vec![Value::U64(b)])
            )
            .await
            .kind,
        Kind::Reply
    );
    let edges = client
        .call(Some(1), op::RELATIONSHIP, edge_shape, edge(2))
        .await;
    assert!(
        protocol::into_list(client.decode(
            &edges,
            list(types(vec![primitive("u64"), text(), primitive("u64")]))
        ))
        .unwrap()
        .is_empty()
    );
}

#[tokio::test]
async fn conditional_removal_schema_conflicts_and_invalid_inputs_preserve_authoritative_state() {
    let fixture = Fixture::new(ServerConfig::default()).await;
    let mut client = fixture.client(NATIVE).await;
    let a = client.create(1).await;
    let b = client.create(1).await;
    client
        .set(a, &fixture.fingerprint, vec![0x81, 5], None)
        .await;
    let token = client.get(a, &fixture.fingerprint).await.1;
    let wrong_slot = client
        .set(b, &fixture.fingerprint, vec![0x81, 6], Some(token.clone()))
        .await;
    assert_eq!(client.error(&wrong_slot), "revision_handle");
    let remove_shape = types(vec![primitive("u64"), text(), text(), option_type(bytes())]);
    let remove = tuple(vec![
        Value::U64(a),
        Value::String(COMPONENT.into()),
        Value::String(fixture.fingerprint.clone()),
        protocol::optional(Some(Value::Bytes(token.clone()))),
    ]);
    let removed = client
        .call(
            Some(1),
            op::REMOVE_COMPONENT,
            remove_shape.clone(),
            remove.clone(),
        )
        .await;
    assert_eq!(
        client.decode(&removed, primitive("bool")),
        Value::Bool(true)
    );
    let stale = client
        .call(Some(1), op::REMOVE_COMPONENT, remove_shape, remove)
        .await;
    assert_eq!(client.error(&stale), "revision_conflict");
    let bad_schema = client
        .call(
            Some(1),
            op::INSTALL,
            types(vec![list(text())]),
            tuple(vec![Value::List(vec![Value::String(
                "malformed schema".into(),
            )])]),
        )
        .await;
    assert_eq!(client.error(&bad_schema), "schema_error");
    let changed = SCHEMA.replace("value: u64", "value: u32");
    let conflict = client
        .call(
            Some(1),
            op::INSTALL,
            types(vec![list(text())]),
            tuple(vec![Value::List(vec![Value::String(changed)])]),
        )
        .await;
    assert_eq!(client.error(&conflict), "schema_conflict");
    assert_eq!(client.get(a, &fixture.fingerprint).await.0, None);
}

#[tokio::test]
async fn connection_slots_text_frames_and_protocol_negotiation_are_bounded() {
    let fixture = Fixture::new(ServerConfig {
        max_sessions: 1,
        handshake_timeout: Duration::from_millis(100),
        ..Default::default()
    })
    .await;
    let (mut idle, _) = connect_async(&fixture.url).await.unwrap();
    assert!(connect_async(&fixture.url).await.is_err());
    let _ = timeout(Duration::from_secs(5), idle.next()).await.unwrap();
    let (mut raw, _) = connect_async(&fixture.url).await.unwrap();
    let codec = Protocol::new(4096).unwrap();
    let request = codec
        .request(
            1,
            Some(1),
            op::CREATE_ENTITY,
            &types(vec![]),
            &tuple(vec![]),
        )
        .unwrap();
    raw.send(Message::Binary(codec.encode(&request).unwrap().into()))
        .await
        .unwrap();
    let Message::Binary(response) = raw.next().await.unwrap().unwrap() else {
        panic!("error response")
    };
    assert_eq!(codec.decode(&response).unwrap().kind, Kind::Error);
    let _ = timeout(Duration::from_secs(5), raw.next()).await.unwrap();
    let (mut raw, _) = connect_async(&fixture.url).await.unwrap();
    let request = codec
        .request(
            1,
            None,
            op::HELLO,
            &types(vec![
                text(),
                list(primitive("u16")),
                list(text()),
                list(primitive("u8")),
            ]),
            &tuple(vec![
                Value::String(NATIVE.into()),
                Value::List(vec![Value::U16(2)]),
                Value::List(vec![Value::String(protocol::VALUE_PROFILE.into())]),
                Value::List(vec![]),
            ]),
        )
        .unwrap();
    raw.send(Message::Binary(codec.encode(&request).unwrap().into()))
        .await
        .unwrap();
    let Message::Binary(response) = raw.next().await.unwrap().unwrap() else {
        panic!("error response")
    };
    let response = codec.decode(&response).unwrap();
    let fields = protocol::into_tuple(
        codec
            .decode_body(&types(vec![text(), text()]), &response.body)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(fields[0], Value::String("unsupported_version".into()));
    let _ = timeout(Duration::from_secs(5), raw.next()).await.unwrap();
    let mut client = fixture.client(NATIVE).await;
    client
        .socket
        .send(Message::Text("not a binary envelope".into()))
        .await
        .unwrap();
    let _ = timeout(Duration::from_secs(5), client.socket.next())
        .await
        .unwrap();
}

#[tokio::test]
async fn heartbeat_expiry_releases_unresponsive_execution_ownership() {
    let fixture = Fixture::new(ServerConfig {
        heartbeat_interval: Duration::from_millis(100),
        ..Default::default()
    })
    .await;
    let mut idle = fixture.client(NATIVE).await;
    let entity = idle.create(1).await;
    idle.call(
        Some(1),
        op::ATTACH_BEHAVIOUR,
        types(vec![primitive("u64"), text()]),
        tuple(vec![Value::U64(entity), Value::String(DEVICE.into())]),
    )
    .await;
    assert_eq!(idle.register().await.kind, Kind::Reply);
    // Stop polling this socket: its WebSocket driver cannot answer Ping frames.
    let mut observer = fixture.client(NATIVE).await;
    timeout(Duration::from_secs(5), async {
        loop {
            let reply = observer
                .call(
                    Some(1),
                    op::INSTANCES,
                    types(vec![option_type(primitive("u64"))]),
                    tuple(vec![protocol::optional(Some(Value::U64(entity)))]),
                )
                .await;
            let mut fields = protocol::into_tuple(observer.decode(&reply, instances_type()))
                .unwrap()
                .into_iter();
            let behaviours = protocol::into_list(fields.next().unwrap()).unwrap();
            let fields = protocol::into_tuple(behaviours[0].clone()).unwrap();
            if fields[2] == Value::U8(1) {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(observer.register().await.kind, Kind::Reply);
}
