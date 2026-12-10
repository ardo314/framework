//! Loopback-only test host used by sdks/python/tests/run_conformance.py.
use framework_runtime_core::{Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use framework_sdk::{Capability, Client};
use framework_transport::{CredentialGrant, ParticipantKind, Server, ServerConfig};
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
            name: "execution.framework",
            text: include_str!("../../../conformance/schemas/python/execution.framework"),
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
            Value::Record(BTreeMap::from([("value".into(), Value::U64(42))])),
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
    let server = Server::new(
        store,
        vec![
            CredentialGrant::new(TOKEN, ParticipantKind::Native, [first, second], caps)?,
            CredentialGrant::new(
                READ_TOKEN,
                ParticipantKind::Native,
                [first],
                [Capability::Read],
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
                        &framework_schema::ValueType::Primitive("u64".into()),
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
                        &framework_schema::ValueType::Primitive("u64".into()),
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

fn event_source(concrete: &str, fingerprint: &str) -> framework_transport::EventSource {
    framework_transport::EventSource {
        target: 1,
        entity: None,
        concrete: format!("test:python-world@1.0.0/{concrete}"),
        fingerprint: fingerprint.into(),
        contract: "test:python-world@1.0.0/events".into(),
        contract_fingerprint: fingerprint.into(),
        event: "tick".into(),
    }
}
