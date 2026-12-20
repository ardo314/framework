//! Native plugin hosting over an existing authoritative world.
use crate::{
    CallContext, Capability, Client, Diagnostic, EntityHandle, Error, HandlerFuture, PeerConfig,
    Registration, RemoteWorld, Result, Value, schema::DeclarationKind,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    ops::Deref,
    pin::Pin,
    sync::{Arc, Mutex},
};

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

type InstanceHandler = Arc<dyn Fn(CallContext, String, Value) -> HandlerFuture + Send + Sync>;

/// A generated, stateful implementation object with its exact concrete contract.
#[derive(Clone)]
pub struct InstanceBinding {
    type_id: &'static str,
    fingerprint: &'static str,
    handler: InstanceHandler,
}
impl InstanceBinding {
    #[doc(hidden)]
    pub fn new<F, Fut>(type_id: &'static str, fingerprint: &'static str, handler: F) -> Self
    where
        F: Fn(CallContext, String, Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
    {
        Self {
            type_id,
            fingerprint,
            handler: Arc::new(move |context, method, args| {
                Box::pin(handler(context, method, args))
            }),
        }
    }
}

type InstanceHandlers = Arc<Mutex<BTreeMap<Option<u64>, InstanceBinding>>>;
struct AttachedEntry {
    world: RemoteWorld,
    handlers: InstanceHandlers,
    registration: Registration,
}
#[derive(Default)]
struct AttachedPlugins {
    entries: BTreeMap<(u64, &'static str), AttachedEntry>,
    running: bool,
}

/// Native SDK startup client. Attachment handles are valid for this session only.
pub struct PluginClient {
    client: Client,
    diagnostics: tokio::sync::mpsc::Receiver<Diagnostic>,
    attached: Arc<tokio::sync::Mutex<AttachedPlugins>>,
}
impl PluginClient {
    pub async fn connect(
        url: &str,
        credential: &str,
        capabilities: &[Capability],
        peer: PeerConfig,
    ) -> Result<Self> {
        let (client, diagnostics) = Client::connect(url, credential, capabilities, peer).await?;
        Ok(Self {
            client,
            diagnostics,
            attached: Arc::new(tokio::sync::Mutex::new(AttachedPlugins::default())),
        })
    }
    pub async fn world(&self, id: u64) -> Result<PluginWorld> {
        Ok(PluginWorld {
            world: self.client.world(id).await?,
            attached: self.attached.clone(),
        })
    }
    pub async fn close(&self) {
        self.client.close().await;
    }
    pub async fn run(mut self, shutdown: impl Future<Output = Result<()>>) -> Result<()> {
        let mut attached = self.attached.lock().await;
        if attached.running || attached.entries.is_empty() {
            return Err(Error::Value);
        }
        attached.running = true;
        let entries = std::mem::take(&mut attached.entries);
        drop(attached);
        let worlds: BTreeMap<_, _> = entries
            .values()
            .map(|entry| (entry.world.handle(), entry.world.clone()))
            .collect();
        let result = async {
            for world in worlds.values() { ready(world).await?; }
            tokio::pin!(shutdown);
            loop {
                tokio::select! {
                    result = &mut shutdown => { result?; break; }
                    diagnostic = self.diagnostics.recv() => match diagnostic {
                        Some(Diagnostic::Notification(notice)) if notice.frame.operation == crate::protocol::op::LIFECYCLE_CHANGED => {
                            if let Some(world) = notice.frame.world.and_then(|id| worlds.get(&id)) { ready(world).await?; }
                        }
                        Some(Diagnostic::Disconnected) | None => return Err(Error::Closed),
                        _ => {}
                    }
                }
            }
            for entry in entries.into_values().rev() { entry.registration.unregister().await?; }
            Ok(())
        }.await;
        self.client.close().await;
        result
    }
}

#[derive(Clone)]
pub struct PluginWorld {
    world: RemoteWorld,
    attached: Arc<tokio::sync::Mutex<AttachedPlugins>>,
}
impl Deref for PluginWorld {
    type Target = RemoteWorld;
    fn deref(&self) -> &RemoteWorld {
        &self.world
    }
}
impl PluginWorld {
    pub async fn get_or_create_entity(
        &self,
        key: &str,
        existing: Option<EntityHandle>,
    ) -> Result<PluginEntity> {
        Ok(PluginEntity {
            world: self.clone(),
            entity: self.world.get_or_create_entity(key, existing).await?,
        })
    }
    pub fn implementation_entity(&self, entity: EntityHandle) -> Result<PluginEntity> {
        self.world.check_entity(entity)?;
        Ok(PluginEntity {
            world: self.clone(),
            entity,
        })
    }
    pub async fn attach_service(&self, binding: InstanceBinding) -> Result<()> {
        self.attach_instance(DeclarationKind::Service, None, binding)
            .await
    }
    pub async fn attach_system(&self, binding: InstanceBinding) -> Result<()> {
        self.attach_instance(DeclarationKind::System, None, binding)
            .await
    }
    async fn attach_instance(
        &self,
        kind: DeclarationKind,
        entity: Option<EntityHandle>,
        binding: InstanceBinding,
    ) -> Result<()> {
        self.world
            .check_type(binding.type_id, binding.fingerprint)?;
        self.world.with_metadata(|metadata| {
            if metadata
                .declaration(binding.type_id)
                .is_none_or(|declaration| declaration.kind != kind)
            {
                return Err(Error::Schema(binding.type_id.into()));
            }
            Ok(())
        })?;
        if let Some(entity) = entity {
            self.world.check_entity(entity)?;
        }
        let mut attached = self.attached.lock().await;
        if attached.running {
            return Err(Error::Value);
        }
        let key = (self.world.handle(), binding.type_id);
        let identity = entity.map(|entity| entity.id().to_u64());
        let handlers = attached
            .entries
            .get(&key)
            .map(|entry| entry.handlers.clone())
            .unwrap_or_default();
        {
            let handlers = handlers.lock().map_err(|_| Error::Closed)?;
            if let Some(previous) = handlers.get(&identity) {
                return if Arc::ptr_eq(&previous.handler, &binding.handler) {
                    Ok(())
                } else {
                    Err(Error::Registered)
                };
            }
        }
        match kind {
            DeclarationKind::Behaviour => {
                self.world
                    .attach(entity.ok_or(Error::Context)?, binding.type_id)
                    .await?
            }
            DeclarationKind::Service => self.world.declare_service(binding.type_id).await?,
            DeclarationKind::System => self.world.declare_system(binding.type_id).await?,
            _ => return Err(Error::Value),
        }
        handlers
            .lock()
            .map_err(|_| Error::Closed)?
            .insert(identity, binding);
        if let std::collections::btree_map::Entry::Vacant(slot) = attached.entries.entry(key) {
            let dispatch = handlers.clone();
            let registration =
                self.world
                    .register(key.1, move |context, method, args| {
                        let selected = dispatch.lock().ok().and_then(|handlers| {
                            handlers
                                .get(&context.entity.map(|entity| entity.id().to_u64()))
                                .cloned()
                        });
                        async move {
                            (selected.ok_or(Error::Context)?.handler)(context, method, args).await
                        }
                    })
                    .await?;
            slot.insert(AttachedEntry {
                world: self.world.clone(),
                handlers,
                registration,
            });
        }
        Ok(())
    }
}

pub struct PluginEntity {
    world: PluginWorld,
    entity: EntityHandle,
}
impl PluginEntity {
    pub fn handle(&self) -> EntityHandle {
        self.entity
    }
    pub async fn attach_behaviour(&self, binding: InstanceBinding) -> Result<()> {
        self.world
            .attach_instance(DeclarationKind::Behaviour, Some(self.entity), binding)
            .await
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
        let credential = match std::env::var("FRAMEWORK_CREDENTIAL") {
            Ok(value) => value,
            Err(std::env::VarError::NotPresent) => {
                let path = std::env::var_os("FRAMEWORK_CREDENTIAL_FILE").ok_or(Error::Value)?;
                std::fs::read_to_string(path)
                    .map_err(|_| Error::Value)?
                    .trim()
                    .to_owned()
            }
            Err(_) => return Err(Error::Value),
        };
        Ok(Self {
            url: std::env::var("FRAMEWORK_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:7760/v2/sessions".into()),
            credential,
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
