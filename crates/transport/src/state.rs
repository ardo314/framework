use crate::routing::{CallSet, Delivery};
use crate::subscriptions::Subscriptions;
use crate::{
    Capability, ConfigError, CredentialGrant, ParticipantKind, ServerConfig,
    protocol::{
        self, Envelope, Kind, Protocol, ProtocolError, bytes, list, primitive, text, tuple, types,
    },
};
use framework_runtime_core::{ComponentRevision, ExecutionConnection, WorldId, WorldStore};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use subtle::ConstantTimeEq;
use tokio::sync::{Semaphore, mpsc, watch};

pub(crate) struct Revision {
    pub world: u64,
    pub entity: u64,
    pub component: String,
    pub revision: ComponentRevision,
}
pub(crate) struct Session {
    pub bulk: bool,
    pub worlds: BTreeSet<u64>,
    pub capabilities: BTreeSet<Capability>,
    pub last_request: u64,
    pub connections: BTreeMap<u64, ExecutionConnection>,
    pub revisions: BTreeMap<Vec<u8>, Revision>,
    pub revision_order: VecDeque<Vec<u8>>,
    pub next_revision: u64,
    pub output: mpsc::Sender<Envelope>,
    pub kill: watch::Sender<bool>,
}
impl Session {
    pub fn accept(&mut self, request: &Envelope) -> Result<(), ProtocolError> {
        if request.version != protocol::VERSION
            || request.kind != Kind::Request
            || request.id <= self.last_request
        {
            return Err(ProtocolError::new(
                "request_order",
                "request IDs must increase within protocol-v1 sessions",
            ));
        }
        self.last_request = request.id;
        Ok(())
    }
    pub fn require(&self, capability: Capability) -> Result<(), ProtocolError> {
        if !self.capabilities.contains(&capability) {
            return Err(ProtocolError::new("forbidden", "capability not negotiated"));
        }
        Ok(())
    }
    pub fn add_revision(
        &mut self,
        session_id: &[u8],
        revision: Revision,
        limit: usize,
    ) -> Result<Vec<u8>, ProtocolError> {
        let next = self
            .next_revision
            .checked_add(1)
            .ok_or_else(|| ProtocolError::new("exhausted", "revision handle space exhausted"))?;
        self.next_revision = next;
        let token = [session_id, &next.to_be_bytes()].concat();
        if self.revisions.len() >= limit {
            if let Some(old) = self.revision_order.pop_front() {
                self.revisions.remove(&old);
            }
        }
        self.revisions.insert(token.clone(), revision);
        self.revision_order.push_back(token.clone());
        Ok(token)
    }
}

pub(crate) struct State {
    pub protocol: Arc<Protocol>,
    pub max_frame: usize,
    pub transfers: Arc<crate::bulk::Transfers>,
    pub store: WorldStore,
    pub worlds: BTreeMap<u64, WorldId>,
    pub sessions: BTreeMap<Vec<u8>, Session>,
    pub last_session: u64,
    pub calls: CallSet,
    pub subscriptions: Subscriptions,
    pub streams: crate::streams::Streams,
    pub next_call_poll: std::time::Instant,
}
impl State {
    pub fn disconnect(&mut self, id: &[u8]) {
        let mut closing = VecDeque::from([id.to_vec()]);
        while let Some(id) = closing.pop_front() {
            if let Some(session) = self.sessions.remove(&id) {
                let _ = session.kill.send(true);
                self.transfers.disconnected(&id);
                self.subscriptions.disconnected(&id);
                let mut changed_worlds = Vec::new();
                for (handle, connection) in session.connections {
                    if let Some(world) = self
                        .worlds
                        .get(&handle)
                        .and_then(|id| self.store.world_mut(*id).ok())
                    {
                        let _ = world.disconnect_execution(connection);
                        changed_worlds.push(handle);
                    }
                }
                for handle in changed_worlds {
                    self.refresh_subscriptions(handle);
                }
                let deliveries = self.calls.disconnected(&id, std::time::Instant::now());
                for delivery in deliveries {
                    if let Some(id) = self.try_delivery(delivery) {
                        closing.push_back(id);
                    }
                }
                let deliveries = self.streams.reconcile(&mut self.calls);
                for delivery in deliveries {
                    if let Some(id) = self.try_delivery(delivery) {
                        closing.push_back(id);
                    }
                }
            }
        }
    }
    pub fn reconcile_streams(&mut self) {
        let deliveries = self.streams.reconcile(&mut self.calls);
        self.deliver(deliveries);
        self.streams.flush(&self.sessions);
    }
    pub fn refresh_subscriptions(&mut self, handle: u64) {
        if let Some(world) = self
            .worlds
            .get(&handle)
            .and_then(|id| self.store.world(*id).ok())
        {
            self.subscriptions.refresh(handle, world);
        }
        self.flush_subscriptions();
    }
    pub fn flush_subscriptions(&mut self) {
        self.subscriptions.flush(&self.sessions);
    }
    pub fn deliver(&mut self, deliveries: Vec<Delivery>) {
        let mut failed = Vec::new();
        for delivery in deliveries {
            if let Some(id) = self.try_delivery(delivery) {
                failed.push(id);
            }
        }
        for id in failed {
            self.disconnect(&id);
        }
    }
    fn try_delivery(&self, delivery: Delivery) -> Option<Vec<u8>> {
        let session = self.sessions.get(&delivery.session)?;
        let failed = match delivery.envelope {
            Ok(mut frame) => {
                if frame.operation == protocol::op::CANCEL_DISPATCH {
                    if let Ok(framework_runtime_core::Value::Tuple(v)) = self
                        .protocol
                        .decode_body(&types(vec![primitive("u64"), text()]), &frame.body)
                    {
                        if let Some(framework_runtime_core::Value::U64(id)) = v.first() {
                            self.transfers.cancel(&delivery.session, frame.world, *id);
                        }
                    }
                }
                let deadline = self
                    .calls
                    .entries
                    .get(&frame.id)
                    .map(|c| c.deadline)
                    .unwrap_or_else(std::time::Instant::now);
                if crate::bulk::external(&frame, self.max_frame / 2)
                    && (!session.bulk
                        || self
                            .transfers
                            .outgoing_until(
                                &delivery.session,
                                session.kill.subscribe(),
                                &mut frame,
                                deadline,
                            )
                            .is_err())
                {
                    return Some(delivery.session);
                }
                session.output.try_send(frame).is_err()
            }
            Err(_) => true,
        };
        failed.then_some(delivery.session)
    }
    pub fn maintain_calls(&mut self, now: std::time::Instant) {
        let Self {
            store,
            worlds,
            calls,
            ..
        } = self;
        let (deliveries, failed) = calls.maintain(now, |world, permit| {
            worlds
                .get(&world)
                .and_then(|id| store.world(*id).ok())
                .and_then(|w| w.execution_directive(permit).ok())
        });
        self.deliver(deliveries);
        for id in failed {
            self.disconnect(&id);
        }
        self.reconcile_streams();
    }
    pub fn notify(&mut self, world: u64, envelope: Envelope) {
        let mut failed = Vec::new();
        for (id, session) in &self.sessions {
            if session.worlds.contains(&world)
                && (session.capabilities.contains(&Capability::Read)
                    || session.capabilities.contains(&Capability::Execute))
                && session.output.try_send(envelope.clone()).is_err()
            {
                failed.push(id.clone());
            }
        }
        for id in failed {
            self.disconnect(&id);
        }
    }
}

pub(crate) struct Host {
    pub persistence_active: AtomicBool,
    pub blob_uploads: crate::blobs::Uploads,
    pub blobs: Option<Arc<Mutex<framework_runtime_core::BlobStore>>>,
    pub transfers: Arc<crate::bulk::Transfers>,
    pub state: Mutex<State>,
    pub config: ServerConfig,
    pub grants: Vec<CredentialGrant>,
    pub protocol: Arc<Protocol>,
    pub slots: Arc<Semaphore>,
    pub closing: AtomicBool,
    pub shutdown: watch::Sender<bool>,
}
impl Host {
    pub fn new(
        store: WorldStore,
        grants: Vec<CredentialGrant>,
        config: ServerConfig,
    ) -> Result<Self, ConfigError> {
        config.validate()?;
        let worlds: BTreeMap<_, _> = store
            .worlds()
            .take(config.max_worlds + 1)
            .enumerate()
            .map(|(index, id)| (index as u64 + 1, id))
            .collect();
        if worlds.len() > config.max_worlds || grants.is_empty() || grants.len() > 256 {
            return Err(ConfigError::Invalid(
                "invalid hosted world or credential count",
            ));
        }
        let existing: BTreeSet<_> = worlds.values().copied().collect();
        let mut digests = BTreeSet::new();
        for grant in &grants {
            if !grant.worlds.is_subset(&existing) || !digests.insert(grant.digest) {
                return Err(ConfigError::Invalid(
                    "unknown granted world or duplicate credential",
                ));
            }
        }
        let protocol = Arc::new(
            Protocol::with_body_limit(config.max_message_bytes, config.max_bulk_bytes)
                .map_err(|_| ConfigError::Metadata)?,
        );
        let transfers = Arc::new(crate::bulk::Transfers::new(&config));
        let slots = Arc::new(Semaphore::new(config.max_sessions));
        let (shutdown, _) = watch::channel(false);
        Ok(Self {
            persistence_active: AtomicBool::new(false),
            blob_uploads: Default::default(),
            blobs: None,
            transfers: transfers.clone(),
            state: Mutex::new(State {
                protocol: protocol.clone(),
                max_frame: config.max_message_bytes,
                transfers,
                store,
                worlds,
                sessions: BTreeMap::new(),
                last_session: 0,
                calls: CallSet::new(&config, protocol.clone()),
                subscriptions: Subscriptions::new(protocol.clone(), config.clone()),
                streams: crate::streams::Streams::new(protocol.clone(), config.clone()),
                next_call_poll: std::time::Instant::now(),
            }),
            config,
            grants,
            protocol,
            slots,
            closing: AtomicBool::new(false),
            shutdown,
        })
    }
    pub fn authenticate(
        &self,
        request: &Envelope,
        origin_browser: bool,
        output: mpsc::Sender<Envelope>,
        kill: watch::Sender<bool>,
    ) -> Result<(Vec<u8>, Envelope), ProtocolError> {
        if request.version != protocol::VERSION
            || request.kind != Kind::Request
            || request.id == 0
            || request.world.is_some()
            || request.operation != protocol::op::HELLO
            || self.closing.load(Ordering::Acquire)
        {
            return Err(ProtocolError::new(
                "bad_handshake",
                "expected protocol-v1 Hello request",
            ));
        }
        let shape = types(vec![
            text(),
            list(primitive("u16")),
            list(text()),
            list(primitive("u8")),
        ]);
        let mut body =
            protocol::into_tuple(self.protocol.decode_body(&shape, &request.body)?)?.into_iter();
        let token = protocol::text_value(body.next())?;
        if !crate::config::valid_token(&token) {
            return Err(ProtocolError::new("unauthorized", "invalid credential"));
        }
        let versions = protocol::into_list(body.next().ok_or_else(ProtocolError::malformed)?)?;
        let profiles = protocol::into_list(body.next().ok_or_else(ProtocolError::malformed)?)?;
        let wanted = protocol::into_list(body.next().ok_or_else(ProtocolError::malformed)?)?;
        if versions.len() > 16 || profiles.len() > 16 || wanted.len() > 6 {
            return Err(ProtocolError::malformed());
        }
        if !versions.contains(&framework_runtime_core::Value::U16(protocol::VERSION))
            || !profiles.contains(&framework_runtime_core::Value::String(
                protocol::VALUE_PROFILE.into(),
            ))
        {
            return Err(ProtocolError::new(
                "unsupported_version",
                "no supported protocol/value profile",
            ));
        }
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let mut matched = None;
        for (index, grant) in self.grants.iter().enumerate() {
            if bool::from(digest.ct_eq(&grant.digest)) {
                matched = Some(index);
            }
        }
        let grant = matched
            .map(|index| &self.grants[index])
            .ok_or_else(|| ProtocolError::new("unauthorized", "invalid credential"))?;
        let mut capabilities = BTreeSet::new();
        for value in wanted {
            let capability = Capability::from_wire(protocol::u8_value(Some(value))?)
                .ok_or_else(ProtocolError::malformed)?;
            if grant.capabilities.contains(&capability)
                && !(capability == Capability::Execute
                    && (origin_browser || grant.kind == ParticipantKind::Browser))
            {
                capabilities.insert(capability);
            }
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| ProtocolError::new("internal", "state unavailable"))?;
        if self.closing.load(Ordering::Acquire) {
            return Err(ProtocolError::new(
                "invalid_session",
                "server is shutting down",
            ));
        }
        let next = state
            .last_session
            .checked_add(1)
            .ok_or_else(|| ProtocolError::new("exhausted", "session identity exhausted"))?;
        // HTTP uses the live session as a bearer: another session must not be able
        // to derive it by incrementing a server-wide counter.
        let mut id = vec![0; 24];
        getrandom::fill(&mut id)
            .map_err(|_| ProtocolError::new("internal", "session entropy unavailable"))?;
        if state.sessions.contains_key(&id) {
            return Err(ProtocolError::new("internal", "session identity collision"));
        }
        let worlds: BTreeSet<_> = state
            .worlds
            .iter()
            .filter(|(_, world)| grant.worlds.contains(world))
            .map(|(handle, _)| *handle)
            .collect();
        use framework_runtime_core::Value;
        let bulk = profiles.contains(&Value::String(protocol::BULK_PROFILE.into()));
        let reply_body = self.protocol.encode_body(
            &types(vec![
                bytes(),
                list(primitive("u8")),
                list(primitive("u64")),
                primitive("u32"),
                primitive("u16"),
                text(),
            ]),
            &tuple(vec![
                Value::Bytes(id.clone()),
                Value::List(capabilities.iter().map(|c| Value::U8(*c as u8)).collect()),
                Value::List(worlds.iter().copied().map(Value::U64).collect()),
                Value::U32(self.config.max_message_bytes as u32),
                Value::U16(self.config.calls_per_caller as u16),
                Value::String(
                    if bulk {
                        protocol::BULK_PROFILE
                    } else {
                        protocol::VALUE_PROFILE
                    }
                    .into(),
                ),
            ]),
        )?;
        state.last_session = next;
        state.sessions.insert(
            id.clone(),
            Session {
                bulk,
                worlds,
                capabilities,
                last_request: request.id,
                connections: BTreeMap::new(),
                revisions: BTreeMap::new(),
                revision_order: VecDeque::new(),
                next_revision: 0,
                output,
                kill,
            },
        );
        Ok((
            id,
            Envelope {
                version: protocol::VERSION,
                kind: Kind::Reply,
                id: request.id,
                world: None,
                operation: request.operation,
                body: reply_body,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use framework_runtime_core::Value;
    use framework_schema::{SchemaSource, compile_packages};

    #[test]
    fn stalled_notification_queue_disconnects_owner_without_erasing_world_data() {
        let schemas = compile_packages(&[SchemaSource {
            name: "queue.framework",
            text: "package test:queue@1.0.0; behaviour worker;",
        }])
        .unwrap();
        let mut store = WorldStore::new().unwrap();
        let world_id = store.create_world().unwrap();
        store
            .world_mut(world_id)
            .unwrap()
            .install_packages(&schemas)
            .unwrap();
        store.world_mut(world_id).unwrap().create_entity().unwrap();
        let token = "test-queue-credential-not-a-real-secret";
        let grant = CredentialGrant::new(
            token,
            ParticipantKind::Native,
            [world_id],
            [Capability::Read, Capability::Execute],
        )
        .unwrap();
        assert!(!format!("{grant:?}").contains(token));
        let host = Host::new(
            store,
            vec![grant],
            ServerConfig {
                output_queue: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let hello = host
            .protocol
            .request(
                1,
                None,
                protocol::op::HELLO,
                &types(vec![
                    text(),
                    list(primitive("u16")),
                    list(text()),
                    list(primitive("u8")),
                ]),
                &tuple(vec![
                    Value::String(token.into()),
                    Value::List(vec![Value::U16(1)]),
                    Value::List(vec![Value::String(protocol::VALUE_PROFILE.into())]),
                    Value::List(vec![Value::U8(0), Value::U8(3)]),
                ]),
            )
            .unwrap();
        let (output, _stalled) = mpsc::channel(1);
        let (kill, killed) = watch::channel(false);
        let (id, _) = host.authenticate(&hello, false, output, kill).unwrap();
        let register = host
            .protocol
            .request(
                2,
                Some(1),
                protocol::op::REGISTER,
                &types(vec![text()]),
                &tuple(vec![Value::String("test:queue@1.0.0/worker".into())]),
            )
            .unwrap();
        host.dispatch(&id, &register).unwrap();
        let mut state = host.state.lock().unwrap();
        let executable = state
            .store
            .world(world_id)
            .unwrap()
            .executable_type("test:queue@1.0.0/worker")
            .unwrap();
        assert!(
            state
                .store
                .world(world_id)
                .unwrap()
                .implementation_owner(&executable)
                .unwrap()
                .is_some()
        );
        let notification = Envelope {
            version: 1,
            kind: Kind::Notification,
            id: 0,
            world: Some(1),
            operation: protocol::op::LIFECYCLE_CHANGED,
            body: vec![],
        };
        state.notify(1, notification.clone());
        state.notify(1, notification);
        assert!(*killed.borrow());
        assert!(state.sessions.is_empty());
        assert!(
            state
                .store
                .world(world_id)
                .unwrap()
                .implementation_owner(&executable)
                .unwrap()
                .is_none()
        );
        assert_eq!(state.store.world(world_id).unwrap().entities().count(), 1);
    }
}
