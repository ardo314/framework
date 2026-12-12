//! Loopback-only test host used by the installed Node/browser SDK acceptance suite.
use framework_runtime_core::{Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use framework_sdk::{Client, LifecycleAction, protocol};
use framework_transport::{Capability, CredentialGrant, ParticipantKind, Server, ServerConfig};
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
    ])?;
    let mut store = WorldStore::new()?;
    let first = store.create_world()?;
    let second = store.create_world()?;
    for id in [first, second] {
        let world = store.world_mut(id)?;
        world.install_packages(&packages)?;
        let entity = world.create_entity()?;
        let component = world.component_type(COUNTER)?;
        world.set_component(entity, &component, counter(42))?;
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
    let server = Server::new(
        store,
        vec![
            CredentialGrant::new(TOKEN, ParticipantKind::Native, [first, second], caps)?,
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
                ],
            )?,
            CredentialGrant::new(READ, ParticipantKind::Native, [first], [Capability::Read])?,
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
    let ready_worlds = enabled.clone();
    let event_plugin = plugin.clone();
    let drain = tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let framework_sdk::Diagnostic::Notification(notification) = event {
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
    for handle in [1, 2] {
        let world = plugin.world(handle).await?;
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
    client.close().await;
    plugin.close().await;
    drop(registrations);
    drain.abort();
    server.shutdown();
    task.abort();
    println!("Rust SDK verified Node/browser u64 writes");
    Ok(())
}

fn counter(value: u64) -> Value {
    Value::Record(BTreeMap::from([("value".into(), Value::U64(value))]))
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
