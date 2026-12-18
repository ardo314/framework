//! Native plugin hosting over an existing authoritative world.
use crate::{Capability, Client, Diagnostic, Error, PeerConfig, Registration, RemoteWorld, Result};
use std::{collections::BTreeSet, future::Future, pin::Pin};

type Register =
    for<'a> fn(&'a RemoteWorld) -> Pin<Box<dyn Future<Output = Result<Registration>> + Send + 'a>>;

/// A generated, statically typed implementation registration adapter.
pub struct PluginBinding {
    type_id: &'static str,
    register: Register,
}

impl PluginBinding {
    #[doc(hidden)]
    pub fn new(type_id: &'static str, register: Register) -> Self {
        Self { type_id, register }
    }
}

pub struct PluginConfig {
    pub url: String,
    pub credential: String,
    pub world: u64,
    pub capabilities: Vec<Capability>,
    pub peer: PeerConfig,
}

impl PluginConfig {
    pub fn from_env() -> Result<Self> {
        Ok(Self {
            url: std::env::var("FRAMEWORK_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:7760/v2/sessions".into()),
            credential: std::env::var("FRAMEWORK_CREDENTIAL").map_err(|_| Error::Value)?,
            world: std::env::var("FRAMEWORK_WORLD")
                .unwrap_or_else(|_| "1".into())
                .parse()
                .map_err(|_| Error::Value)?,
            capabilities: vec![Capability::Read, Capability::Execute],
            peer: PeerConfig::default(),
        })
    }
}

async fn ready(world: &RemoteWorld) -> Result<()> {
    match world.ready().await {
        Err(Error::Remote { code, .. }) if code == "stale_lifecycle" => Ok(()),
        result => result,
    }
}

/// Register all implementations, renew readiness on lifecycle changes and close on shutdown.
pub async fn serve_plugin(
    config: PluginConfig,
    bindings: &[PluginBinding],
    shutdown: impl Future<Output = Result<()>>,
) -> Result<()> {
    if bindings.is_empty()
        || bindings
            .iter()
            .map(|b| b.type_id)
            .collect::<BTreeSet<_>>()
            .len()
            != bindings.len()
        || !config.capabilities.contains(&Capability::Read)
        || !config.capabilities.contains(&Capability::Execute)
    {
        return Err(Error::Value);
    }
    let (client, mut diagnostics) = Client::connect(
        &config.url,
        &config.credential,
        &config.capabilities,
        config.peer,
    )
    .await?;
    let result = async {
        let world = client.world(config.world).await?;
        let mut registrations = Vec::with_capacity(bindings.len());
        for binding in bindings { registrations.push((binding.register)(&world).await?); }
        ready(&world).await?;
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                result = &mut shutdown => {
                    result?;
                    for registration in registrations.into_iter().rev() { registration.unregister().await?; }
                    return Ok(());
                }
                diagnostic = diagnostics.recv() => match diagnostic {
                    Some(Diagnostic::Notification(notice)) if notice.frame.world == Some(config.world) && notice.frame.operation == crate::protocol::op::LIFECYCLE_CHANGED => ready(&world).await?,
                    Some(Diagnostic::Disconnected) | None => return Err(Error::Closed),
                    _ => {}
                }
            }
        }
    }.await;
    client.close().await;
    result
}

/// Run a native plugin using environment configuration and Ctrl+C shutdown.
pub async fn run_plugin(bindings: &[PluginBinding]) -> Result<()> {
    serve_plugin(PluginConfig::from_env()?, bindings, async {
        tokio::signal::ctrl_c().await.map_err(|_| Error::Closed)
    })
    .await
}
