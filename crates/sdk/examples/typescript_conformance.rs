//! Loopback-only test host used by the installed Node/browser SDK acceptance suite.
use framework_runtime_core::{Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use framework_sdk::{Client, LifecycleAction, protocol};
use framework_transport::{Capability, CredentialGrant, ParticipantKind, Server, ServerConfig};
use std::{collections::BTreeMap, io::Write};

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
    let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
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
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)
    })
    .await??;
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
