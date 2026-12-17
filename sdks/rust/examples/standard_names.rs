//! Create an entity and attach the independently installed standard Name component.
pub mod bindings {
    include!("standard/names_bindings.rs");
}

pub use bindings::framework_names_v1_0_0::name::Value as Name;
use framework_sdk::{Client, EntityHandle, PeerConfig, RemoteWorld, Result};

/// Create an entity with a display label using generated component bindings.
/// The host must first install `framework:names@1.0.0` in this world.
pub async fn create_named(world: &RemoteWorld, value: String) -> Result<EntityHandle> {
    world.check_type(Name::TYPE_ID, Name::PACKAGE_FINGERPRINT)?;
    let entity = world.create_entity().await?;
    world.set(entity, &Name { value }).await?;
    Ok(entity)
}

#[allow(dead_code)] // Also compiled as a module by the runtime acceptance test.
#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let usage = || {
        std::io::Error::other(
            "usage: standard_names <HTTP session URL> <world ID> <label>; set FRAMEWORK_CREDENTIAL",
        )
    };
    let mut args = std::env::args().skip(1);
    let endpoint = args.next().ok_or_else(usage)?;
    let world = args.next().ok_or_else(usage)?.parse::<u64>()?;
    let label = args.next().ok_or_else(usage)?;
    if args.next().is_some() {
        return Err(usage().into());
    }
    let credential = std::env::var("FRAMEWORK_CREDENTIAL")?;
    let (client, _diagnostics) = Client::connect(
        &endpoint,
        &credential,
        &[
            framework_sdk::Capability::Read,
            framework_sdk::Capability::Write,
        ],
        PeerConfig::default(),
    )
    .await?;
    let result = async {
        let world = client.world(world).await?;
        let entity = create_named(&world, label).await?;
        println!("Created named entity {}", entity.id().to_u64());
        Ok(())
    }
    .await;
    client.close().await;
    result
}
