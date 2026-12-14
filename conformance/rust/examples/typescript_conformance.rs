//! Loopback-only test host used by the installed Node/browser SDK acceptance suite.
use framework_runtime_core::network::{CredentialGrant, ParticipantKind, Server, ServerConfig};
use framework_runtime_core::{BlobLimits, BlobStore, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use framework_sdk::Capability;
use framework_sdk::Value;
use framework_sdk::{Client, LifecycleAction, protocol};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    sync::{Arc, Mutex},
};

const TOKEN: &str = "typescript-conformance-native-credential-000001";
const BROWSER: &str = "typescript-conformance-browser-credential-00001";
const READ: &str = "typescript-conformance-read-credential-00000001";
const COUNTER: &str = "test:sdk@1.0.0/counter";
const OWNED: &str = "test:typescript-world@1.0.0/owned";
const OWNED_MARKER: &str = "test:typescript-world@1.0.0/owned-marker";
#[path = "typescript_conformance/acceptance.rs"]
mod acceptance;
#[path = "typescript_conformance/streams.rs"]
mod streams;
#[path = "typescript_conformance/transfers.rs"]
mod transfers;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let origin = std::env::args()
        .nth(1)
        .ok_or("expected test browser Origin")?;
    let packages = compile_packages(&[
        SchemaSource {
            name: "sdk.framework",
            text: include_str!("../tests/fixtures/sdk.framework"),
        },
        SchemaSource {
            name: "world.framework",
            text: include_str!("../../../conformance/schemas/typescript/world.framework"),
        },
        SchemaSource {
            name: "execution.framework",
            text: include_str!("../../../conformance/schemas/typescript/execution.framework"),
        },
        SchemaSource {
            name: "events.framework",
            text: include_str!("../../../conformance/schemas/typescript/events.framework"),
        },
        SchemaSource {
            name: "stream-values.framework",
            text: include_str!("../../../conformance/schemas/typescript/stream-values.framework"),
        },
        SchemaSource {
            name: "transfers.framework",
            text: include_str!("../../../conformance/schemas/typescript/transfers.framework"),
        },
        SchemaSource {
            name: "shared-conformance.framework",
            text: include_str!("../../../conformance/schemas/python/conformance.framework"),
        },
        SchemaSource {
            name: "streams.framework",
            text: include_str!("../../../conformance/schemas/typescript/streams.framework"),
        },
    ])?;
    let mut store = WorldStore::new()?;
    let first = store.create_world()?;
    let second = store.create_world()?;
    for id in [first, second] {
        let world = store.world_mut(id)?;
        world.install_packages(&packages)?;
        let entity = world.create_entity()?;
        let component = world.component_type(COUNTER)?;
        world.set_component(
            entity,
            &component,
            framework_runtime_core::Value::Record(BTreeMap::from([(
                "value".into(),
                framework_runtime_core::Value::U64(42),
            )])),
        )?;
        // Persistent presence remains queryable without an execution registration.
        world.attach_behaviour(entity, "test:typescript-world@1.0.0/marker")?;
        world.attach_behaviour(entity, OWNED_MARKER)?;
    }
    let caps = [
        Capability::Read,
        Capability::Write,
        Capability::InstallSchema,
        Capability::Execute,
        Capability::Lifecycle,
        Capability::Invoke,
    ];
    let mut blobs = BlobStore::open(
        std::env::args()
            .nth(2)
            .ok_or("expected blob test directory")?,
        BlobLimits::default(),
    )?;
    let content: Vec<u8> = (0u8..251).cycle().take(2 * 1024 * 1024).collect();
    let digest: [u8; 32] = Sha256::digest(&content).into();
    for id in [first, second] {
        let mut upload = blobs.begin_upload(id, content.len() as u64, digest)?;
        for chunk in content.chunks(65536) {
            upload.write_chunk(chunk)?;
        }
        upload.finish()?;
    }
    let server = Server::with_blobs(
        store,
        blobs,
        vec![
            CredentialGrant::new(
                TOKEN,
                ParticipantKind::Native,
                [first, second],
                caps.map(framework_conformance::server_capability),
            )?,
            CredentialGrant::new(
                BROWSER,
                ParticipantKind::Browser,
                [first, second],
                [
                    Capability::Read,
                    Capability::Write,
                    Capability::InstallSchema,
                    Capability::Lifecycle,
                    Capability::Invoke,
                ]
                .map(framework_conformance::server_capability),
            )?,
            CredentialGrant::new(
                READ,
                ParticipantKind::Native,
                [first],
                [framework_runtime_core::network::Capability::Read],
            )?,
        ],
        ServerConfig {
            allowed_origins: vec![origin],
            ..Default::default()
        },
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("ws://{}/v1/ws", listener.local_addr()?);
    let router = server.router();
    let task = tokio::spawn(async move { axum::serve(listener, router).await });
    // Independent execution ownership lets both TypeScript clients inspect availability
    // and cooperative reports without implementing/registering any TypeScript provider.
    let (plugin, mut events) = Client::connect(&url, TOKEN, &caps, Default::default()).await?;
    let enabled = Arc::new(Mutex::new(BTreeSet::new()));
    let received_events = Arc::new(Mutex::new(BTreeSet::new()));
    let observed_events = received_events.clone();
    let ready_worlds = enabled.clone();
    let event_plugin = plugin.clone();
    let drain = tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let framework_sdk::Diagnostic::Notification(notification) = event {
                if notification.frame.operation == protocol::op::APPLICATION_EVENT {
                    if let Some(handle) = notification.frame.world {
                        if let Ok(world) = event_plugin.world(handle).await {
                            if let Ok(Value::Tuple(fields)) = world.decode_notification(
                                &notification,
                                &protocol::event_notification_type(),
                            ) {
                                if let Some(Value::Bytes(payload)) = fields.get(2) {
                                    if matches!(
                                        world.decode_dynamic(&protocol::primitive("u64"), payload),
                                        Ok(Value::U64(u64::MAX))
                                    ) {
                                        if let Ok(mut seen) = observed_events.lock() {
                                            seen.insert(handle);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if notification.frame.operation == 100 {
                    if let Some(handle) = notification.frame.world {
                        if ready_worlds
                            .lock()
                            .map(|set| set.contains(&handle))
                            .unwrap_or(false)
                        {
                            if let Ok(world) = event_plugin.world(handle).await {
                                if matches!(world.lifecycle(LifecycleAction::Inspect).await, Ok(status) if status.state == framework_sdk::WorldState::Running)
                                {
                                    let _ = world.ready().await;
                                }
                            }
                        }
                    }
                }
            }
        }
    });
    let mut registrations = Vec::new();
    let mut stream_registrations = BTreeMap::new();
    let mut stream_progress = BTreeMap::new();
    let mut stream_owners = Vec::new();
    let mut stream_drains = Vec::new();
    for handle in [1, 2] {
        let world = plugin.world(handle).await?;
        world.declare_service(acceptance::CHECKER).await?;
        registrations.push(
            world
                .register(acceptance::CHECKER, acceptance::verify)
                .await?,
        );
        world.declare_service(transfers::RUST).await?;
        registrations.push(world.register(transfers::RUST, transfers::handle).await?);
        world.declare_service(streams::WORKER).await?;
        let progress = Arc::new(std::sync::atomic::AtomicU64::new(0));
        stream_progress.insert(handle, progress.clone());
        stream_registrations.insert(
            handle,
            world
                .register(streams::WORKER, move |context, method, arguments| {
                    streams::handle(context, method, arguments, progress.clone())
                })
                .await?,
        );
        world.declare_service(OWNED).await?;
        for concrete in [OWNED, OWNED_MARKER] {
            registrations.push(
                world
                    .register(concrete, |_, _, _| async { Ok(Value::U64(42)) })
                    .await?,
            );
        }
        world
            .declare_service("test:typescript-execution@1.0.0/rust-worker")
            .await?;
        registrations.push(
            world
                .register("test:typescript-execution@1.0.0/rust-worker", execution)
                .await?,
        );
        world
            .declare_service("test:typescript-events@1.0.0/rust-emitter")
            .await?;
        registrations.push(
            world
                .register("test:typescript-events@1.0.0/rust-emitter", emit_event)
                .await?,
        );
        world
            .declare_service("test:typescript-events@1.0.0/node-emitter")
            .await?;
        let reflection = world.reflection()?;
        let package = reflection
            .iter()
            .find(|p| p.schema().package == "test:typescript-events@1.0.0")
            .ok_or("event package missing")?;
        let source = framework_sdk::wire::EventSource {
            target: 1,
            entity: None,
            concrete: "test:typescript-events@1.0.0/node-emitter".into(),
            fingerprint: package.fingerprint().into(),
            contract: "test:typescript-events@1.0.0/base".into(),
            contract_fingerprint: package.fingerprint().into(),
            event: "tick".into(),
        };
        world
            .request_raw(
                protocol::op::SUBSCRIBE_EVENT,
                &protocol::event_source_type(),
                &source.value(),
            )
            .await?;
        if handle == 1 {
            world.ready().await?;
        } else {
            let status = world.lifecycle(LifecycleAction::Inspect).await?;
            world
                .request_raw(
                    protocol::op::REPORT_LIFECYCLE,
                    &protocol::types(vec![
                        protocol::primitive("u64"),
                        protocol::primitive("u8"),
                        protocol::text(),
                    ]),
                    &Value::Tuple(vec![
                        Value::U64(status.generation),
                        Value::U8(2),
                        Value::String("fixture failure".into()),
                    ]),
                )
                .await?;
        }
    }
    println!("{url}");
    std::io::stdout().flush()?;
    loop {
        let line = tokio::task::spawn_blocking(|| {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).map(|_| line)
        })
        .await??;
        if line.trim() == "verify" || line.is_empty() {
            break;
        }
        if let Some(handle) = line.trim().strip_prefix("transfers ") {
            let handle: u64 = handle.parse()?;
            transfers::verify_node(plugin.world(handle).await?).await?;
            println!("transfers-verified-{handle}");
            std::io::stdout().flush()?;
            continue;
        }
        if let Some((action, handle)) = line
            .trim()
            .split_once(' ')
            .filter(|(action, _)| action.starts_with("stream-"))
        {
            let handle: u64 = handle.parse()?;
            match action {
                "stream-node-verify" => {
                    streams::verify_node(plugin.world(handle).await?).await?;
                }
                "stream-unregister" => {
                    stream_registrations
                        .remove(&handle)
                        .ok_or("missing stream registration")?
                        .unregister()
                        .await?;
                }
                "stream-register" => {
                    // Replacement tables require a fresh execution session. Keep the
                    // original session alive for already-admitted output streams.
                    let (owner, mut diagnostics) =
                        Client::connect(&url, TOKEN, &caps, Default::default()).await?;
                    let world = owner.world(handle).await?;
                    let progress = stream_progress
                        .get(&handle)
                        .ok_or("invalid stream world")?
                        .clone();
                    stream_registrations.insert(
                        handle,
                        world
                            .register(streams::WORKER, move |context, method, arguments| {
                                streams::handle(context, method, arguments, progress.clone())
                            })
                            .await?,
                    );
                    world.ready().await?;
                    let ready_owner = owner.clone();
                    stream_drains.push(tokio::spawn(async move {
                        while let Some(event) = diagnostics.recv().await {
                            if let framework_sdk::Diagnostic::Notification(notification) = event {
                              if notification.frame.operation == 100 {
                                if let Ok(world) = ready_owner.world(handle).await {
                                    if matches!(world.lifecycle(LifecycleAction::Inspect).await, Ok(status) if status.state == framework_sdk::WorldState::Running) {
                                        let _ = world.ready().await;
                                    }
                                }
                              }
                            }
                        }
                    }));
                    stream_owners.push(owner);
                }
                _ => return Err("invalid stream control".into()),
            }
            println!("{action}-{handle}");
            std::io::stdout().flush()?;
            continue;
        }
        let handle: u64 = line
            .trim()
            .strip_prefix("execution ")
            .ok_or("unknown test control")?
            .parse()?;
        if ![1, 2].contains(&handle) {
            return Err("invalid test world".into());
        }
        enabled
            .lock()
            .map_err(|_| "poisoned test readiness set")?
            .insert(handle);
        println!("execution-ready-{handle}");
        std::io::stdout().flush()?;
    }
    // Independent Rust decoding confirms both runtimes wrote exact u64 values.
    let (client, _events) = Client::connect(&url, TOKEN, &caps, Default::default()).await?;
    for handle in [1, 2] {
        let world = client.world(handle).await?;
        if world.get_dynamic(world.entity(1)?, COUNTER).await?.value != Some(counter(u64::MAX)) {
            return Err(format!("TypeScript world {handle} did not preserve u64 maximum").into());
        }
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if received_events
            .lock()
            .map_err(|_| "poisoned event verification")?
            .len()
            == 2
        {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("Rust SDK did not receive Node events in both worlds".into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    client.close().await;
    plugin.close().await;
    drop(registrations);
    drop(stream_registrations);
    for owner in stream_owners {
        owner.close().await;
    }
    for drain in stream_drains {
        drain.abort();
    }
    drain.abort();
    server.shutdown();
    task.abort();
    println!("Rust SDK verified Node/browser u64 writes");
    println!("Rust SDK verified Node event u64 payloads in both worlds");
    Ok(())
}

fn counter(value: u64) -> Value {
    Value::Record(BTreeMap::from([("value".into(), Value::U64(value))]))
}

async fn emit_event(
    context: framework_sdk::CallContext,
    method: String,
    arguments: Value,
) -> framework_sdk::Result<Value> {
    let Value::Tuple(values) = arguments else {
        return Err(framework_sdk::Error::Value);
    };
    let [Value::U64(value)] = values.as_slice() else {
        return Err(framework_sdk::Error::Value);
    };
    if method != "emit" {
        return Err(framework_sdk::Error::Value);
    }
    let packages = context.world.reflection()?;
    let package = packages
        .iter()
        .find(|p| p.schema().package == "test:typescript-events@1.0.0")
        .ok_or(framework_sdk::Error::Value)?;
    let source = framework_sdk::wire::EventSource {
        target: 1,
        entity: None,
        concrete: "test:typescript-events@1.0.0/rust-emitter".into(),
        fingerprint: package.fingerprint().into(),
        contract: "test:typescript-events@1.0.0/base".into(),
        contract_fingerprint: package.fingerprint().into(),
        event: "tick".into(),
    };
    let bytes = context
        .world
        .encode_dynamic(&protocol::primitive("u64"), &Value::U64(*value))?;
    context
        .world
        .request_raw(
            protocol::op::PUBLISH_EVENT,
            &protocol::publish_event_type(),
            &Value::Tuple(vec![source.value(), Value::Bytes(bytes)]),
        )
        .await?;
    Ok(Value::Tuple(vec![]))
}

async fn execution(
    mut context: framework_sdk::CallContext,
    method: String,
    arguments: Value,
) -> framework_sdk::Result<Value> {
    let Value::Tuple(values) = arguments else {
        return Err(framework_sdk::Error::Value);
    };
    match method.as_str() {
        "read" => Ok(Value::U64(42)),
        "echo" | "alias" => values.into_iter().next().ok_or(framework_sdk::Error::Value),
        "sum" => {
            let [Value::U64(left), Value::U64(right)] = values.as_slice() else {
                return Err(framework_sdk::Error::Value);
            };
            left.checked_add(*right)
                .map(Value::U64)
                .ok_or(framework_sdk::Error::Value)
        }
        "domain" => Ok(Value::Result(Err(Some(Box::new(Value::String(
            "rust-domain".into(),
        )))))),
        "unit" => Ok(Value::Tuple(vec![])),
        "nested" => Ok(context
            .world
            .callable("test:typescript-execution@1.0.0/nested-worker", None)?
            .call(
                "read",
                Value::Tuple(vec![]),
                std::time::Duration::from_secs(5),
            )
            .await?
            .value),
        "wait" | "hold" => {
            context.cancellation.cancelled().await;
            Err(framework_sdk::Error::Value)
        }
        _ => Err(framework_sdk::Error::Value),
    }
}
