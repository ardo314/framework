//! Loopback-only test host used by sdks/python/tests/run_conformance.py.
use framework_runtime_core::network::{CredentialGrant, ParticipantKind, Server, ServerConfig};
use framework_runtime_core::{BlobLimits, BlobStore, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use framework_sdk::Value;
use framework_sdk::{Capability, Client};
use std::{collections::BTreeMap, io::Write};

const TOKEN: &str = "python-conformance-native-credential-000001";
const READ_TOKEN: &str = "python-conformance-read-credential-0000001";
const COUNTER: &str = "test:sdk@1.0.0/counter";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let packages = compile_packages(&[
        SchemaSource {
            name: "sdk.framework",
            text: include_str!("../tests/fixtures/sdk.framework"),
        },
        SchemaSource {
            name: "values.framework",
            text: include_str!("../../../conformance/encoding/values.framework"),
        },
        SchemaSource {
            name: "world.framework",
            text: include_str!("../../../conformance/schemas/python/world.framework"),
        },
        SchemaSource {
            name: "streams.framework",
            text: include_str!("../../../conformance/schemas/python/streams.framework"),
        },
        SchemaSource {
            name: "execution.framework",
            text: include_str!("../../../conformance/schemas/python/execution.framework"),
        },
        SchemaSource {
            name: "transfers.framework",
            text: include_str!("../../../conformance/schemas/python/transfers.framework"),
        },
        SchemaSource {
            name: "conformance.framework",
            text: include_str!("../../../conformance/schemas/python/conformance.framework"),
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
    }
    let caps = [
        Capability::Read,
        Capability::Write,
        Capability::Lifecycle,
        Capability::InstallSchema,
        Capability::Execute,
        Capability::Invoke,
    ];
    let blob_path = std::env::args()
        .nth(1)
        .ok_or("expected blob test directory")?;
    let blobs = BlobStore::open(blob_path, BlobLimits::default())?;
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
                READ_TOKEN,
                ParticipantKind::Native,
                [first],
                [framework_runtime_core::network::Capability::Read],
            )?,
        ],
        ServerConfig::default(),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("ws://{}/v1/ws", listener.local_addr()?);
    let router = server.router();
    let task = tokio::spawn(async move { axum::serve(listener, router).await });
    // An independent Rust implementation remains connected while Python tests run.
    let (rust_plugin, mut rust_events) =
        Client::connect(&url, TOKEN, &caps, Default::default()).await?;
    let rust_world = rust_plugin.world(2).await?;
    let rust_type = "test:python-execution@1.0.0/rust-worker";
    rust_world.declare_service(rust_type).await?;
    let _rust_registration = rust_world
        .register(rust_type, |context, method, arguments| async move {
            match method.as_str() {
                "read" => Ok(Value::U64(42)),
                "echo" => {
                    let Value::Tuple(values) = arguments else {
                        return Err(framework_sdk::Error::Value);
                    };
                    values.into_iter().next().ok_or(framework_sdk::Error::Value)
                }
                "domain" => Ok(Value::Result(Err(Some(Box::new(Value::String(
                    "rust-domain".into(),
                )))))),
                "nothing" | "unit" => Ok(Value::Tuple(vec![])),
                "wait" => {
                    let mut cancellation = context.cancellation;
                    cancellation.cancelled().await;
                    Ok(Value::U64(0))
                }
                "nested" => {
                    let target = context
                        .world
                        .callable("test:python-execution@1.0.0/worker", None)?;
                    Ok(target
                        .call(
                            "read",
                            Value::Tuple(vec![]),
                            std::time::Duration::from_secs(5),
                        )
                        .await?
                        .value)
                }
                _ => Err(framework_sdk::Error::Value),
            }
        })
        .await?;
    let event_fingerprint = packages
        .packages()
        .iter()
        .find(|p| p.schema().package == "test:python-world@1.0.0")
        .ok_or("missing event fixture")?
        .fingerprint()
        .to_owned();
    let source = event_source("publisher", &event_fingerprint);
    rust_world.declare_service(&source.concrete).await?;
    let _event_registration = rust_world
        .register(
            &source.concrete.clone(),
            move |context, method, arguments| {
                let source = source.clone();
                async move {
                    if method != "emit" {
                        return Err(framework_sdk::Error::Value);
                    }
                    let Value::Tuple(mut values) = arguments else {
                        return Err(framework_sdk::Error::Value);
                    };
                    let value = values.pop().ok_or(framework_sdk::Error::Value)?;
                    let bytes = context.world.encode_dynamic(
                        &framework_sdk::ValueType::Primitive("u64".into()),
                        &value,
                    )?;
                    context
                        .world
                        .request_raw(
                            framework_sdk::protocol::op::PUBLISH_EVENT,
                            &framework_sdk::protocol::publish_event_type(),
                            &Value::Tuple(vec![source.value(), Value::Bytes(bytes)]),
                        )
                        .await?;
                    Ok(value)
                }
            },
        )
        .await?;
    let python_source = event_source("python-publisher", &event_fingerprint);
    rust_world.declare_service(&python_source.concrete).await?;
    rust_world
        .request_raw(
            framework_sdk::protocol::op::SUBSCRIBE_EVENT,
            &framework_sdk::protocol::event_source_type(),
            &python_source.value(),
        )
        .await?;
    let stream_type = "test:python-streams@1.0.0/rust-worker";
    rust_world.declare_service(stream_type).await?;
    rust_world
        .declare_service("test:python-streams@1.0.0/worker")
        .await?;
    let _stream_registration = rust_world
        .register(stream_type, rust_stream_handler)
        .await?;
    let bulk_type = "test:python-transfers@1.0.0/rust-worker";
    rust_world.declare_service(bulk_type).await?;
    let _bulk_registration = rust_world
        .register(bulk_type, |context, method, arguments| async move {
            let Value::Tuple(mut fields) = arguments else {
                return Err(framework_sdk::Error::Value);
            };
            let value = fields.pop().ok_or(framework_sdk::Error::Value)?;
            match method.as_str() {
                "echo" => Ok(value),
                "relay" => Ok(context
                    .world
                    .callable("test:python-transfers@1.0.0/worker", None)?
                    .call(
                        "echo",
                        Value::Tuple(vec![value]),
                        std::time::Duration::from_secs(10),
                    )
                    .await?
                    .value),
                _ => Err(framework_sdk::Error::Value),
            }
        })
        .await?;
    let checker = "test:python-conformance@1.0.0/checker";
    rust_world.declare_service(checker).await?;
    let _checker_registration = rust_world.register(checker, verify_asset).await?;
    rust_world
        .lifecycle(framework_sdk::LifecycleAction::Start)
        .await?;
    rust_world.ready().await?;
    println!("{url}");
    std::io::stdout().flush()?;
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)
    })
    .await??;

    // Independent Rust SDK verifies the Python-written value after Python exits.
    let (client, _events) = Client::connect(&url, TOKEN, &caps, Default::default()).await?;
    let world = client.world(1).await?;
    let read = world.get_dynamic(world.entity(1)?, COUNTER).await?;
    if read.value
        != Some(Value::Record(BTreeMap::from([(
            "value".into(),
            Value::U64(u64::MAX),
        )])))
    {
        return Err("Rust SDK did not observe the Python-written u64 maximum".into());
    }
    // A real Rust subscriber independently decodes the Python publication.
    let observed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(diagnostic) = rust_events.recv().await {
            if let framework_sdk::Diagnostic::Notification(notification) = diagnostic {
                if notification.frame.operation == framework_sdk::protocol::op::APPLICATION_EVENT {
                    let value = rust_world.decode_notification(
                        &notification,
                        &framework_sdk::protocol::event_notification_type(),
                    )?;
                    let Value::Tuple(fields) = value else {
                        return Err(framework_sdk::Error::Protocol);
                    };
                    let Some(Value::Bytes(payload)) = fields.get(2) else {
                        return Err(framework_sdk::Error::Protocol);
                    };
                    return rust_world.decode_dynamic(
                        &framework_sdk::ValueType::Primitive("u64".into()),
                        payload,
                    );
                }
            }
        }
        Err(framework_sdk::Error::Closed)
    })
    .await??;
    if observed != Value::U64(987654321) {
        return Err("Rust did not observe Python event".into());
    }
    println!("Rust SDK observed Python event");
    client.close().await;
    rust_plugin.close().await;
    server.shutdown();
    task.abort();
    println!("Rust SDK observed Python-written u64 maximum");
    Ok(())
}

async fn verify_asset(
    context: framework_sdk::CallContext,
    method: String,
    arguments: Value,
) -> framework_sdk::Result<Value> {
    if method != "verify" {
        return Err(framework_sdk::Error::Method(method));
    }
    let Value::Tuple(mut arguments) = arguments else {
        return Err(framework_sdk::Error::Value);
    };
    let asset = arguments.pop().ok_or(framework_sdk::Error::Value)?;
    let Value::Named { value, .. } = &asset else {
        return Err(framework_sdk::Error::Value);
    };
    let Value::Record(fields) = value.as_ref() else {
        return Err(framework_sdk::Error::Value);
    };
    let Some(Value::EntityRef(entity)) = fields.get("entity") else {
        return Err(framework_sdk::Error::Value);
    };
    let content = fields.get("content").ok_or(framework_sdk::Error::Value)?;
    let edition = fields.get("edition").ok_or(framework_sdk::Error::Value)?;
    let saved = context
        .world
        .get_dynamic(*entity, "test:python-conformance@1.0.0/asset-state")
        .await?;
    if saved.value
        != Some(Value::Record(BTreeMap::from([
            ("content".into(), content.clone()),
            ("edition".into(), edition.clone()),
        ])))
    {
        return Err(framework_sdk::Error::Value);
    }
    context
        .world
        .set_dynamic(
            *entity,
            "test:python-conformance@1.0.0/verified",
            &Value::Record(BTreeMap::from([("edition".into(), edition.clone())])),
            None,
        )
        .await?;
    Ok(asset)
}

fn event_source(concrete: &str, fingerprint: &str) -> framework_sdk::wire::EventSource {
    framework_sdk::wire::EventSource {
        target: 1,
        entity: None,
        concrete: format!("test:python-world@1.0.0/{concrete}"),
        fingerprint: fingerprint.into(),
        contract: "test:python-world@1.0.0/events".into(),
        contract_fingerprint: fingerprint.into(),
        event: "tick".into(),
    }
}

async fn rust_stream_handler(
    context: framework_sdk::CallContext,
    method: String,
    arguments: Value,
) -> framework_sdk::Result<Value> {
    let scope = context.streams.ok_or(framework_sdk::Error::Value)?;
    let Value::Tuple(fields) = arguments else {
        return Err(framework_sdk::Error::Value);
    };
    let number = match fields.first() {
        Some(Value::U64(n)) => *n,
        _ => return Err(framework_sdk::Error::Value),
    };
    let ty = framework_sdk::ValueType::Primitive("u64".into());
    match method.as_str() {
        "sum" => {
            let mut receiver = scope
                .receiver(number)
                .await
                .map_err(|_| framework_sdk::Error::Value)?;
            let mut total = 0u64;
            while let Some(bytes) = receiver
                .recv()
                .await
                .map_err(|_| framework_sdk::Error::Value)?
            {
                let Value::U64(value) = context.world.decode_dynamic(&ty, &bytes)? else {
                    return Err(framework_sdk::Error::Value);
                };
                total = total
                    .checked_add(value)
                    .ok_or(framework_sdk::Error::Value)?;
            }
            Ok(Value::U64(total))
        }
        "output" | "duplex" => {
            tokio::spawn(async move {
                let outcome = async {
                    let mut sender = scope.sender(1).await?;
                    if method == "output" {
                        for n in 0..number {
                            sender
                                .send(context.world.encode_dynamic(&ty, &Value::U64(n))?)
                                .await?;
                        }
                    } else {
                        // Rust bridges two independent invocations through new channels.
                        let target = context
                            .world
                            .callable("test:python-streams@1.0.0/worker", None)?;
                        let mut nested = target
                            .start(
                                "duplex",
                                Value::Tuple(vec![Value::U64(1)]),
                                std::time::Duration::from_secs(5),
                            )
                            .await?;
                        let nested_scope =
                            nested.streams().await?.ok_or(framework_sdk::Error::Value)?;
                        let mut nested_sender = nested_scope.sender(1).await?;
                        let output = nested.wait().await?;
                        let Value::U64(id) = output.value else {
                            return Err(framework_sdk::Error::Value.into());
                        };
                        let mut nested_receiver = nested_scope.receiver(id).await?;
                        let mut receiver = scope.receiver(number).await?;
                        let input = async {
                            while let Some(bytes) = receiver.recv().await? {
                                nested_sender.send(bytes).await?;
                            }
                            nested_sender.close().await?;
                            Ok::<_, framework_sdk::wire::StreamError>(())
                        };
                        let output = async {
                            while let Some(bytes) = nested_receiver.recv().await? {
                                sender.send(bytes).await?;
                            }
                            Ok::<_, framework_sdk::wire::StreamError>(())
                        };
                        tokio::try_join!(input, output)?;
                    }
                    sender.close().await?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
                }
                .await;
                if let Err(error) = outcome {
                    eprintln!("Rust stream fixture ended: {error}");
                }
            });
            Ok(Value::U64(1))
        }
        _ => Err(framework_sdk::Error::Method(method)),
    }
}
