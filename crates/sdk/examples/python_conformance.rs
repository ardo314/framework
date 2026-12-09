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
    let (rust_plugin, _events) = Client::connect(&url, TOKEN, &caps, Default::default()).await?;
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
    client.close().await;
    rust_plugin.close().await;
    server.shutdown();
    task.abort();
    println!("Rust SDK observed Python-written u64 maximum");
    Ok(())
}
