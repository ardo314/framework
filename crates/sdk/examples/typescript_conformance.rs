//! Loopback-only test host used by the installed Node/browser SDK acceptance suite.
use framework_runtime_core::{Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use framework_sdk::Client;
use framework_transport::{Capability, CredentialGrant, ParticipantKind, Server, ServerConfig};
use std::{collections::BTreeMap, io::Write};

const TOKEN: &str = "typescript-conformance-native-credential-000001";
const BROWSER: &str = "typescript-conformance-browser-credential-00001";
const READ: &str = "typescript-conformance-read-credential-00000001";
const COUNTER: &str = "test:sdk@1.0.0/counter";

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
    }
    let caps = [Capability::Read, Capability::Write, Capability::Execute];
    let server = Server::new(
        store,
        vec![
            CredentialGrant::new(TOKEN, ParticipantKind::Native, [first, second], caps)?,
            CredentialGrant::new(
                BROWSER,
                ParticipantKind::Browser,
                [first, second],
                [Capability::Read, Capability::Write],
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
    server.shutdown();
    task.abort();
    println!("Rust SDK verified Node/browser u64 writes");
    Ok(())
}

fn counter(value: u64) -> Value {
    Value::Record(BTreeMap::from([("value".into(), Value::U64(value))]))
}
