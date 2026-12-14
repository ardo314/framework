//! Real runtime used only by the browser inspector acceptance suite.
use framework_runtime_core::network::{
    Capability, CredentialGrant, ParticipantKind, Server, ServerConfig,
};
use framework_runtime_core::{Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use std::{collections::BTreeMap, io::Write};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let origin = std::env::args().nth(1).ok_or("expected inspector Origin")?;
    let packages = compile_packages(&[SchemaSource {
        name: "inspector.framework",
        text: include_str!("inspector-fixture.framework"),
    }])?;
    let mut store = WorldStore::new()?;
    let first = store.create_world()?;
    let second = store.create_world()?;
    for (id, value) in [(first, u64::MAX), (second, 7)] {
        let world = store.world_mut(id)?;
        world.install_packages(&packages)?;
        let entity = world.create_entity()?;
        let component = world.component_type("test:inspector@1.0.0/counter")?;
        world.set_component(
            entity,
            &component,
            Value::Record(BTreeMap::from([
                ("value".into(), Value::U64(value)),
                (
                    "label".into(),
                    Value::String("<img src=x onerror=alert(1)>".into()),
                ),
            ])),
        )?;
        world.attach_behaviour(entity, "test:inspector@1.0.0/worker")?;
    }
    let server = Server::new(
        store,
        vec![
            CredentialGrant::new(
                "inspector-browser-invoke-credential-0001",
                ParticipantKind::Browser,
                [first, second],
                [Capability::Read, Capability::Write, Capability::Invoke],
            )?,
            CredentialGrant::new(
                "inspector-browser-lifecycle-credential-01",
                ParticipantKind::Browser,
                [first, second],
                [Capability::Read, Capability::Write, Capability::Lifecycle],
            )?,
            CredentialGrant::new(
                "inspector-browser-schema-credential-00001",
                ParticipantKind::Browser,
                [first, second],
                [
                    Capability::Read,
                    Capability::Write,
                    Capability::InstallSchema,
                ],
            )?,
            CredentialGrant::new(
                "inspector-browser-write-credential-000001",
                ParticipantKind::Browser,
                [first, second],
                [Capability::Read, Capability::Write],
            )?,
            CredentialGrant::new(
                "inspector-browser-read-credential-0000001",
                ParticipantKind::Browser,
                [first, second],
                [Capability::Read],
            )?,
            CredentialGrant::new(
                "inspector-native-test-credential-00000001",
                ParticipantKind::Native,
                [first, second],
                [
                    Capability::Read,
                    Capability::Write,
                    Capability::InstallSchema,
                    Capability::Execute,
                    Capability::Lifecycle,
                    Capability::Invoke,
                ],
            )?,
        ],
        ServerConfig {
            allowed_origins: vec![origin],
            ..Default::default()
        },
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    println!("ws://{}/v1/ws", listener.local_addr()?);
    std::io::stdout().flush()?;
    let task = tokio::spawn(async move { axum::serve(listener, server.router()).await });
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)
    })
    .await??;
    task.abort();
    Ok(())
}
