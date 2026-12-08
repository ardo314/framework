use crate::{Error, RemoteWorld, Result, Value};
use framework_runtime_core::{EncodingLimits, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use framework_transport::{
    Cancellation, Capability, IncomingCall, Invocation, Peer, PeerConfig, PeerEvent, StreamScope,
    protocol::{self, bytes, list, op, text, tuple, types},
};
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{Semaphore, mpsc};

pub type HandlerFuture = Pin<Box<dyn Future<Output = Result<Value>> + Send>>;
type Handler = Arc<dyn Fn(CallContext, String, Value) -> HandlerFuture + Send + Sync>;
#[derive(Debug)]
pub enum Diagnostic {
    Notification(crate::Notification),
    HandlerFailed {
        world: u64,
        concrete: String,
        error: String,
    },
    Disconnected,
}
pub(crate) struct Inner {
    pub peer: Peer,
    pub closed: AtomicBool,
    pub worlds: Mutex<BTreeMap<u64, Arc<crate::world::WorldData>>>,
    handlers: Mutex<BTreeMap<(u64, String), Handler>>,
    slots: Arc<Semaphore>,
    events: mpsc::Sender<Diagnostic>,
    encoding: EncodingLimits,
    registration_limit: usize,
}
#[derive(Clone)]
pub struct Client {
    pub(crate) inner: Arc<Inner>,
}
impl Client {
    /// Validated local contracts permit invoke/execute-only sessions without Read.
    /// Runtime checks still enforce concrete fingerprints and capabilities on use.
    pub fn world_with_schemas(&self, handle: u64, sources: &[&str]) -> Result<RemoteWorld> {
        self.inner.ensure()?;
        if !self.worlds().contains(&handle) {
            return Err(Error::Context);
        }
        let compiled = if sources.is_empty() {
            None
        } else {
            Some(compile_packages(
                &sources
                    .iter()
                    .map(|text| SchemaSource {
                        name: "local-sdk-contract",
                        text,
                    })
                    .collect::<Vec<_>>(),
            )?)
        };
        let mut worlds = self.inner.worlds.lock().map_err(|_| Error::Closed)?;
        let data = match worlds.entry(handle) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.get().clone(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let mut store = WorldStore::new()?;
                let id = store.create_world()?;
                entry
                    .insert(Arc::new(crate::world::WorldData {
                        inner: Arc::downgrade(&self.inner),
                        store: Mutex::new(store),
                        id,
                        handle,
                        encoding: self.inner.encoding,
                        lifecycle: Mutex::new(None),
                    }))
                    .clone()
            }
        };
        drop(worlds);
        if let Some(compiled) = compiled {
            data.store
                .lock()
                .map_err(|_| Error::Closed)?
                .world_mut(data.id)?
                .install_packages(&compiled)?;
        }
        Ok(RemoteWorld(data))
    }
    pub async fn connect(
        url: &str,
        credential: &str,
        capabilities: &[Capability],
        config: PeerConfig,
    ) -> Result<(Self, mpsc::Receiver<Diagnostic>)> {
        let encoding = EncodingLimits {
            max_bytes: config.max_bulk_bytes,
            ..Default::default()
        };
        let incoming = config.max_incoming;
        let capacity = config.event_queue;
        let (peer, events) = Peer::connect(url, credential, capabilities, config).await?;
        let (send, receive) = mpsc::channel(capacity);
        let inner = Arc::new(Inner {
            peer,
            closed: AtomicBool::new(false),
            worlds: Mutex::new(BTreeMap::new()),
            handlers: Mutex::new(BTreeMap::new()),
            slots: Arc::new(Semaphore::new(incoming)),
            events: send,
            encoding,
            registration_limit: incoming.saturating_mul(16),
        });
        tokio::spawn(dispatch(Arc::downgrade(&inner), events));
        Ok((Self { inner }, receive))
    }
    pub fn worlds(&self) -> &[u64] {
        self.inner.peer.worlds()
    }
    pub fn capabilities(&self) -> &std::collections::BTreeSet<Capability> {
        self.inner.peer.capabilities()
    }
    pub fn session_id(&self) -> &[u8] {
        self.inner.peer.session_id()
    }
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }
    pub async fn close(&self) {
        self.inner.closed.store(true, Ordering::Release);
        self.inner.peer.close().await;
    }
    /// Reflection is compiled from exact server sources and verified before exposure.
    pub async fn world(&self, handle: u64) -> Result<RemoteWorld> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        if !self.worlds().contains(&handle) {
            return Err(Error::Context);
        }
        if let Some(data) = self
            .inner
            .worlds
            .lock()
            .map_err(|_| Error::Closed)?
            .get(&handle)
        {
            return Ok(RemoteWorld(data.clone()));
        }
        let mut store = WorldStore::new()?;
        let id = store.create_world()?;
        let world = RemoteWorld(Arc::new(crate::world::WorldData {
            inner: Arc::downgrade(&self.inner),
            store: Mutex::new(store),
            id,
            handle,
            encoding: self.inner.encoding,
            lifecycle: Mutex::new(None),
        }));
        world.refresh().await?;
        let mut worlds = self.inner.worlds.lock().map_err(|_| Error::Closed)?;
        let data = worlds
            .entry(handle)
            .or_insert_with(|| world.0.clone())
            .clone();
        Ok(RemoteWorld(data))
    }
}
impl Inner {
    pub fn ensure(&self) -> Result<()> {
        if self.closed.load(Ordering::Acquire) {
            Err(Error::Closed)
        } else {
            Ok(())
        }
    }
    fn diagnostic(&self, event: Diagnostic) {
        if self.events.try_send(event).is_err() {
            self.close_now();
        }
    }
    fn close_now(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let peer = self.peer.clone();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    peer.close().await;
                });
            }
        }
    }
}
#[derive(Clone)]
pub struct CallContext {
    pub world: RemoteWorld,
    pub entity: Option<framework_runtime_core::EntityHandle>,
    pub concrete: String,
    pub method: String,
    pub invocation_id: u64,
    pub cancellation: Cancellation,
    pub streams: Option<StreamScope>,
}
impl CallContext {
    pub fn entity(&self) -> Result<framework_runtime_core::EntityHandle> {
        self.entity.ok_or(Error::Context)
    }
}
pub struct Registration {
    inner: Arc<Inner>,
    world: RemoteWorld,
    concrete: String,
    active: bool,
}
impl Registration {
    pub async fn unregister(mut self) -> Result<()> {
        let result = self
            .world
            .control(
                op::UNREGISTER,
                &types(vec![text()]),
                &tuple(vec![Value::String(self.concrete.clone())]),
            )
            .await;
        self.remove();
        if matches!(&result, Err(Error::Peer(_))) {
            self.inner.closed.store(true, Ordering::Release);
            self.inner.peer.close().await;
        }
        result.map(|_| ())
    }
    fn remove(&mut self) {
        if self.active {
            // Keep the immutable handler for already-admitted dispatch. Replacing
            // a function table requires a fresh session; the wire has no handler epoch.
            self.active = false;
        }
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.remove();
        if !self.inner.closed.load(Ordering::Acquire) {
            let peer = self.inner.peer.clone();
            let world = self.world.handle();
            let concrete = self.concrete.clone();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let result = peer
                        .request(
                            Some(world),
                            op::UNREGISTER,
                            &types(vec![text()]),
                            &tuple(vec![Value::String(concrete)]),
                        )
                        .await;
                    if result
                        .as_ref()
                        .map_or(true, |reply| crate::world::check(&peer, reply).is_err())
                    {
                        peer.close().await;
                    }
                });
            }
        }
    }
}
impl RemoteWorld {
    pub async fn register<F, Fut>(&self, concrete: &str, handler: F) -> Result<Registration>
    where
        F: Fn(CallContext, String, Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
    {
        self.with_metadata(|world| {
            world.executable_type(concrete)?;
            Ok(())
        })?;
        let fingerprint = self.fingerprint(concrete)?;
        let inner = self.inner()?;
        let key = (self.handle(), concrete.to_owned());
        {
            let mut handlers = inner.handlers.lock().map_err(|_| Error::Closed)?;
            if handlers.len() >= inner.registration_limit {
                return Err(Error::Limit);
            }
            match handlers.entry(key.clone()) {
                std::collections::btree_map::Entry::Occupied(_) => return Err(Error::Registered),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(Arc::new(move |context, method, args| {
                        Box::pin(handler(context, method, args))
                    }));
                }
            }
        }
        // Own cleanup before the first await: dropping a pending registration
        // must not strand accepted execution ownership without a token.
        let mut registration = Registration {
            inner: inner.clone(),
            world: self.clone(),
            concrete: concrete.into(),
            active: true,
        };
        let response = self
            .control(
                op::REGISTER_CHECKED,
                &types(vec![text(), text()]),
                &tuple(vec![
                    Value::String(concrete.into()),
                    Value::String(fingerprint),
                ]),
            )
            .await;
        if let Err(error) = response {
            registration.remove();
            inner
                .handlers
                .lock()
                .map_err(|_| Error::Closed)?
                .remove(&key);
            if matches!(&error, Error::Peer(_)) {
                inner.closed.store(true, Ordering::Release);
                inner.peer.close().await;
            }
            return Err(error);
        } else if let Err(error) = self.lifecycle_reply(&response?) {
            inner.close_now();
            return Err(error);
        }
        Ok(registration)
    }
    pub async fn refresh(&self) -> Result<()> {
        let inner = self.inner()?;
        let response = self
            .control(op::SCHEMA_SOURCES, &types(vec![]), &tuple(vec![]))
            .await?;
        let values = self.decode(&response, &list(types(vec![text(), text(), bytes()])))?;
        let Value::List(values) = values else {
            return Err(Error::Protocol);
        };
        let mut records = Vec::new();
        for value in values {
            let mut fields = crate::values::elements(value)?.into_iter();
            let id = protocol::text_value(fields.next()).map_err(|_| Error::Protocol)?;
            let fingerprint = protocol::text_value(fields.next()).map_err(|_| Error::Protocol)?;
            let source = String::from_utf8(
                protocol::bytes_value(fields.next()).map_err(|_| Error::Protocol)?,
            )
            .map_err(|_| Error::Protocol)?;
            records.push((id, fingerprint, source));
        }
        if !records.is_empty() {
            let sources: Vec<_> = records
                .iter()
                .map(|(id, _, source)| SchemaSource {
                    name: id,
                    text: source,
                })
                .collect();
            let compiled = compile_packages(&sources)?;
            if compiled.packages().len() != records.len() {
                return Err(Error::Protocol);
            }
            for (id, fingerprint, _) in &records {
                if compiled
                    .package(id)
                    .is_none_or(|p| p.fingerprint() != fingerprint)
                {
                    return Err(Error::Schema(id.clone()));
                }
            }
            let mut store = self.0.store.lock().map_err(|_| Error::Closed)?;
            store.world_mut(self.0.id)?.install_packages(&compiled)?;
        }
        inner.ensure()
    }
}
async fn dispatch(weak: Weak<Inner>, mut events: mpsc::Receiver<PeerEvent>) {
    while let Some(event) = events.recv().await {
        let Some(inner) = weak.upgrade() else { break };
        match event {
            PeerEvent::Notification(notification) => {
                if notification.operation == op::LIFECYCLE_CHANGED {
                    let world = notification
                        .world
                        .and_then(|id| inner.worlds.lock().ok()?.get(&id).cloned());
                    if let Some(world) = world {
                        if RemoteWorld(world).lifecycle_reply(&notification).is_err() {
                            inner.close_now();
                            break;
                        }
                    }
                }
                inner.diagnostic(Diagnostic::Notification(crate::Notification {
                    frame: notification,
                    session: inner.peer.session_id().to_vec(),
                }))
            }
            PeerEvent::Invocation(call) => {
                let handle = call.request.world;
                let world = handle
                    .and_then(|id| inner.worlds.lock().ok()?.get(&id).cloned())
                    .map(RemoteWorld);
                let invocation = Invocation::decode(inner.peer.protocol(), &call.request);
                let handler = invocation.as_ref().ok().and_then(|i| {
                    inner
                        .handlers
                        .lock()
                        .ok()?
                        .get(&(handle?, i.concrete.clone()))
                        .cloned()
                });
                let permit = inner.slots.clone().try_acquire_owned();
                let weak = weak.clone();
                tokio::spawn(async move {
                    match (world, invocation, handler, permit) {
                        (Some(world), Ok(invocation), Some(handler), Ok(_permit)) => {
                            run_call(weak, world, invocation, handler, call).await
                        }
                        _ => {
                            let _ = call
                                .fail("SDK implementation unavailable or at capacity")
                                .await;
                        }
                    }
                });
            }
        }
    }
    if let Some(inner) = weak.upgrade() {
        inner.closed.store(true, Ordering::Release);
        let _ = inner.events.try_send(Diagnostic::Disconnected);
    }
}
async fn run_call(
    inner: Weak<Inner>,
    world: RemoteWorld,
    invocation: Invocation,
    handler: Handler,
    call: IncomingCall,
) {
    let outcome = async {
        world.check_type(&invocation.concrete, &invocation.fingerprint)?;
        let schema = world.with_metadata(|metadata| {
            framework_transport::MethodSchema::resolve(
                metadata,
                &invocation.concrete,
                &invocation.method,
            )
            .map_err(|_| Error::Schema(invocation.method.clone()))
        })?;
        let arguments = world.with_metadata(|metadata| {
            Ok(metadata
                .call_value_codec(world.0.encoding)?
                .decode(&schema.parameters, &invocation.arguments)?
                .value)
        })?;
        let context = CallContext {
            entity: invocation.entity.map(|id| world.entity(id)).transpose()?,
            world: world.clone(),
            concrete: invocation.concrete.clone(),
            method: invocation.method.clone(),
            invocation_id: call.request.id,
            cancellation: call.cancellation(),
            streams: call.stream_scope.clone(),
        };
        let value = handler(context, invocation.method.clone(), arguments).await?;
        world.with_metadata(|metadata| {
            Ok(metadata
                .call_value_codec(world.0.encoding)?
                .encode(&schema.result, &value)?)
        })
    }
    .await;
    match outcome {
        Ok(bytes) => {
            let _ = call.respond(bytes).await;
        }
        Err(error) => {
            if let Some(inner) = inner.upgrade() {
                inner.diagnostic(Diagnostic::HandlerFailed {
                    world: world.handle(),
                    concrete: invocation.concrete,
                    error: error.to_string(),
                });
            }
            let _ = call.fail(error.to_string()).await;
        }
    }
}
