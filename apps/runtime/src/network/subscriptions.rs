//! Bounded transport observations. Every method runs under the host State mutex.
use crate::network::{
    Capability, EventSource, ServerConfig,
    events::EventKey,
    operations::{core, decode_query, instance_snapshot, query_rows},
    protocol::{self, Envelope, Kind, Protocol, ProtocolError, op, primitive, tuple, types},
    state::{Host, Session},
};
use crate::{Query, Value, World};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};
use tokio::sync::mpsc::error::TrySendError;

enum Observation {
    Query {
        query: Query,
        rows: Vec<Value>,
    },
    Instances(Value),
    Browse {
        request: super::browse::Browse,
        previous: Value,
    },
    Event(EventKey),
}
struct Subscription {
    world: u64,
    sequence: u64,
    observation: Option<Observation>,
    pending: VecDeque<Envelope>,
    terminal_failed: bool,
}
pub(crate) struct Subscriptions {
    entries: BTreeMap<(Vec<u8>, u64), Subscription>,
    protocol: Arc<Protocol>,
    config: ServerConfig,
}
impl Subscriptions {
    pub fn new(protocol: Arc<Protocol>, config: ServerConfig) -> Self {
        Self {
            entries: BTreeMap::new(),
            protocol,
            config,
        }
    }
    fn capacity(&self, session: &[u8]) -> Result<(), ProtocolError> {
        if self.entries.len() >= self.config.max_subscriptions
            || self
                .entries
                .keys()
                .filter(|(owner, _)| owner == session)
                .count()
                >= self.config.subscriptions_per_session
        {
            return Err(ProtocolError::new(
                "subscription_limit",
                "subscription capacity exhausted",
            ));
        }
        Ok(())
    }
    pub fn disconnected(&mut self, session: &[u8]) {
        self.entries.retain(|(owner, _), _| owner != session);
    }
    pub fn refresh(&mut self, handle: u64, world: &World) {
        for ((_, id), subscription) in &mut self.entries {
            if subscription.world != handle || subscription.observation.is_none() {
                continue;
            }
            let result = subscription.update(*id, world, &self.protocol, &self.config);
            subscription.enqueue(*id, result, &self.protocol, &self.config, "resync_required");
        }
    }
    pub fn publish_event(&mut self, handle: u64, key: &EventKey, encoded: &[u8]) {
        for ((_, id), subscription) in &mut self.entries {
            if subscription.world != handle
                || !matches!(&subscription.observation, Some(Observation::Event(source)) if source == key)
            {
                continue;
            }
            let result = subscription.event(*id, encoded, &self.protocol);
            subscription.enqueue(*id, result, &self.protocol, &self.config, "event_gap");
        }
    }
    pub fn flush(&mut self, sessions: &BTreeMap<Vec<u8>, Session>) {
        self.entries.retain(|(owner, _), subscription| {
            let Some(session) = sessions.get(owner) else {
                return false;
            };
            if subscription.terminal_failed {
                let _ = session.kill.send(true);
                return false;
            }
            while let Some(frame) = subscription.pending.pop_front() {
                match session.output.try_send(frame) {
                    Ok(()) => {}
                    Err(TrySendError::Full(frame)) => {
                        subscription.pending.push_front(frame);
                        break;
                    }
                    Err(TrySendError::Closed(_)) => return false,
                }
            }
            subscription.observation.is_some() || !subscription.pending.is_empty()
        });
    }
}

impl Subscription {
    fn enqueue(
        &mut self,
        id: u64,
        result: Result<Option<Envelope>, ProtocolError>,
        protocol: &Protocol,
        config: &ServerConfig,
        terminal_code: &str,
    ) {
        let cause = match result {
            Ok(None) => return,
            Ok(Some(frame)) if self.pending.len() < config.subscription_queue => {
                self.pending.push_back(frame);
                return;
            }
            Ok(Some(_)) => "slow_consumer",
            Err(_) => "observation_limit",
        };
        self.observation = None;
        self.pending.clear();
        let terminal = frame(
            protocol,
            Kind::Notification,
            0,
            self.world,
            op::SUBSCRIPTION_ENDED,
            &protocol::subscription_ended_type(),
            &tuple(vec![
                Value::U64(id),
                Value::U64(self.sequence.saturating_add(1)),
                Value::String(terminal_code.into()),
                Value::String(cause.into()),
            ]),
        );
        match terminal {
            Ok(terminal) => self.pending.push_back(terminal),
            Err(_) => self.terminal_failed = true,
        }
    }
    fn event(
        &mut self,
        id: u64,
        encoded: &[u8],
        protocol: &Protocol,
    ) -> Result<Option<Envelope>, ProtocolError> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| ProtocolError::new("exhausted", "subscription sequence exhausted"))?;
        frame(
            protocol,
            Kind::Notification,
            0,
            self.world,
            op::APPLICATION_EVENT,
            &protocol::event_notification_type(),
            &tuple(vec![
                Value::U64(id),
                Value::U64(self.sequence),
                Value::Bytes(encoded.to_vec()),
            ]),
        )
        .map(Some)
    }

    fn update(
        &mut self,
        id: u64,
        world: &World,
        protocol: &Protocol,
        config: &ServerConfig,
    ) -> Result<Option<Envelope>, ProtocolError> {
        let Some(observation) = &mut self.observation else {
            return Ok(None);
        };
        if matches!(observation, Observation::Event(_)) {
            return Ok(None);
        }
        let next = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| ProtocolError::new("exhausted", "subscription sequence exhausted"))?;
        let (operation, shape, value) = match observation {
            Observation::Query { query, rows } => {
                let current = query_rows(config, world, query)?;
                if *rows == current {
                    return Ok(None);
                }
                let (added, removed, updated) = diff(rows, &current)?;
                *rows = current;
                (
                    op::QUERY_CHANGED,
                    protocol::query_changed_type(),
                    tuple(vec![
                        Value::U64(id),
                        Value::U64(next),
                        Value::List(added),
                        Value::List(removed),
                        Value::List(updated),
                    ]),
                )
            }
            Observation::Instances(previous) => {
                let current = instance_snapshot(config, world, None)?;
                if *previous == current {
                    return Ok(None);
                }
                *previous = current.clone();
                (
                    op::INSTANCES_CHANGED,
                    protocol::subscription_snapshot_type(protocol::instances_type()),
                    tuple(vec![Value::U64(id), Value::U64(next), current]),
                )
            }
            Observation::Browse { request, previous } => {
                let current = request.page(config, world)?;
                if *previous == current {
                    return Ok(None);
                }
                *previous = current.clone();
                (
                    op::BROWSE_CHANGED,
                    protocol::subscription_snapshot_type(super::browse::page_type()),
                    tuple(vec![Value::U64(id), Value::U64(next), current]),
                )
            }
            Observation::Event(_) => return Ok(None),
        };
        self.sequence = next;
        frame(
            protocol,
            Kind::Notification,
            0,
            self.world,
            operation,
            &shape,
            &value,
        )
        .map(Some)
    }
}

type RowChanges = (Vec<Value>, Vec<Value>, Vec<Value>);
fn diff(previous: &[Value], current: &[Value]) -> Result<RowChanges, ProtocolError> {
    fn indexed(rows: &[Value]) -> Result<BTreeMap<u64, &Value>, ProtocolError> {
        rows.iter()
            .map(|row| match row {
                Value::Tuple(fields) => {
                    protocol::u64_value(fields.first().cloned()).map(|id| (id, row))
                }
                _ => Err(ProtocolError::malformed()),
            })
            .collect()
    }
    let old = indexed(previous)?;
    let new = indexed(current)?;
    let mut added = Vec::new();
    let mut updated = Vec::new();
    for (id, row) in &new {
        match old.get(id) {
            None => added.push((*row).clone()),
            Some(before) if before != row => updated.push((*row).clone()),
            _ => {}
        }
    }
    let removed = old
        .keys()
        .filter(|id| !new.contains_key(id))
        .copied()
        .map(Value::U64)
        .collect();
    Ok((added, removed, updated))
}

pub(crate) fn frame(
    protocol: &Protocol,
    kind: Kind,
    id: u64,
    world: u64,
    operation: u16,
    shape: &framework_schema::ValueType,
    value: &Value,
) -> Result<Envelope, ProtocolError> {
    let frame = Envelope {
        version: protocol::VERSION,
        kind,
        id,
        world: Some(world),
        operation,
        body: protocol.encode_body(shape, value)?,
    };
    protocol.encode(&frame)?;
    Ok(frame)
}

impl Host {
    /// Queue the initial reply under the same lock as registration and publication.
    /// This also fences cancellation acknowledgements after already queued changes.
    pub fn subscription(&self, owner: &[u8], request: &Envelope) -> Result<(), ProtocolError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ProtocolError::new("internal", "state unavailable"))?;
        let session = state
            .sessions
            .get_mut(owner)
            .ok_or_else(|| ProtocolError::new("invalid_session", "session has ended"))?;
        session.accept(request)?;
        session.require(Capability::Read)?;
        let handle = request
            .world
            .filter(|w| session.worlds.contains(w))
            .ok_or_else(|| {
                ProtocolError::new("world_forbidden", "world context missing or not authorized")
            })?;
        let output = session.output.clone();
        if request.operation == op::UNSUBSCRIBE {
            let mut args = protocol::into_tuple(
                self.protocol
                    .decode_body(&types(vec![primitive("u64")]), &request.body)?,
            )?
            .into_iter();
            let id = protocol::u64_value(args.next())?;
            let key = (owner.to_vec(), id);
            let removed = state
                .subscriptions
                .entries
                .get(&key)
                .is_some_and(|s| s.world == handle);
            let reply = frame(
                &self.protocol,
                Kind::Reply,
                request.id,
                handle,
                request.operation,
                &primitive("bool"),
                &Value::Bool(removed),
            )?;
            // Queue acknowledgement before committing cancellation, so failure cannot silently succeed.
            output
                .try_send(reply)
                .map_err(|_| ProtocolError::new("output_limit", "session output is full"))?;
            if removed {
                state.subscriptions.entries.remove(&key);
            }
            return Ok(());
        }
        state.subscriptions.capacity(owner)?;
        let world_id = *state
            .worlds
            .get(&handle)
            .ok_or_else(|| ProtocolError::new("world_forbidden", "world not authorized"))?;
        let world = state.store.world(world_id).map_err(core)?;
        let (observation, shape, snapshot) = match request.operation {
            op::SUBSCRIBE_QUERY => {
                let (query, columns) = decode_query(&self.protocol, world, &request.body)?;
                let rows = query_rows(&self.config, world, &query)?;
                let snapshot = tuple(vec![Value::List(columns), Value::List(rows.clone())]);
                (
                    Observation::Query { query, rows },
                    protocol::query_result_type(),
                    snapshot,
                )
            }
            op::SUBSCRIBE_INSTANCES => {
                self.protocol.decode_body(&types(vec![]), &request.body)?;
                let snapshot = instance_snapshot(&self.config, world, None)?;
                (
                    Observation::Instances(snapshot.clone()),
                    protocol::instances_type(),
                    snapshot,
                )
            }
            op::SUBSCRIBE_BROWSE => {
                let request = super::browse::Browse::decode(&self.protocol, &request.body)?;
                let snapshot = request.page(&self.config, world)?;
                (
                    Observation::Browse {
                        request,
                        previous: snapshot.clone(),
                    },
                    super::browse::page_type(),
                    snapshot,
                )
            }
            op::SUBSCRIBE_EVENT => {
                let source = EventSource::decode(&self.protocol, &request.body)?;
                let (key, _) = source.resolve_contract(world)?;
                source.instance_owner(world)?; // Existing but unavailable instances are valid.
                (Observation::Event(key), types(vec![]), tuple(vec![]))
            }
            _ => return Err(ProtocolError::malformed()),
        };
        let reply = frame(
            &self.protocol,
            Kind::Reply,
            request.id,
            handle,
            request.operation,
            &protocol::subscription_snapshot_type(shape),
            &tuple(vec![Value::U64(request.id), Value::U64(0), snapshot]),
        )?;
        output
            .try_send(reply)
            .map_err(|_| ProtocolError::new("output_limit", "session output is full"))?;
        state.subscriptions.entries.insert(
            (owner.to_vec(), request.id),
            Subscription {
                world: handle,
                sequence: 0,
                observation: Some(observation),
                pending: VecDeque::new(),
                terminal_failed: false,
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorldStore;
    use crate::network::{CredentialGrant, ParticipantKind};
    use tokio::sync::{mpsc, watch};

    const TOKEN: &str = "test-subscriptions-not-a-real-secret-000001";

    fn host(config: ServerConfig, capabilities: Vec<Capability>) -> Host {
        let mut store = WorldStore::new().unwrap();
        let world = store.create_world().unwrap();
        let grant =
            CredentialGrant::new(TOKEN, ParticipantKind::Native, [world], capabilities).unwrap();
        Host::new(store, vec![grant], config).unwrap()
    }
    fn authenticate(host: &Host) -> (Vec<u8>, mpsc::Receiver<Envelope>) {
        let (output, receiver) = mpsc::channel(host.config.output_queue);
        let (kill, _) = watch::channel(false);
        let request = host
            .protocol
            .request(
                1,
                None,
                op::HELLO,
                &types(vec![
                    protocol::text(),
                    protocol::list(primitive("u16")),
                    protocol::list(protocol::text()),
                    protocol::list(primitive("u8")),
                ]),
                &tuple(vec![
                    Value::String(TOKEN.into()),
                    Value::List(vec![Value::U16(1)]),
                    Value::List(vec![Value::String(protocol::VALUE_PROFILE.into())]),
                    Value::List(vec![Value::U8(0), Value::U8(1), Value::U8(3)]),
                ]),
            )
            .unwrap();
        let (id, _) = host.authenticate(&request, false, output, kill).unwrap();
        (id, receiver)
    }
    fn query(host: &Host, id: u64) -> Envelope {
        let filter = tuple(vec![
            Value::List(vec![]),
            Value::List(vec![]),
            Value::List(vec![]),
            protocol::optional(None),
        ]);
        host.protocol
            .request(
                id,
                Some(1),
                op::SUBSCRIBE_QUERY,
                &protocol::query_type(),
                &tuple(vec![filter, Value::List(vec![]), Value::List(vec![])]),
            )
            .unwrap()
    }
    fn create(host: &Host, owner: &[u8], id: u64) {
        let request = host
            .protocol
            .request(
                id,
                Some(1),
                op::CREATE_ENTITY,
                &types(vec![]),
                &tuple(vec![]),
            )
            .unwrap();
        assert_eq!(host.dispatch(owner, &request).unwrap().kind, Kind::Reply);
    }
    fn cancel(host: &Host, owner: &[u8], id: u64, subscription: u64) -> Result<(), ProtocolError> {
        let request = host
            .protocol
            .request(
                id,
                Some(1),
                op::UNSUBSCRIBE,
                &types(vec![primitive("u64")]),
                &tuple(vec![Value::U64(subscription)]),
            )
            .unwrap();
        host.subscription(owner, &request)
    }

    #[test]
    fn stalled_subscriber_has_bounded_terminal_and_recovers_with_fresh_snapshot() {
        let host = host(
            ServerConfig {
                output_queue: 1,
                subscription_queue: 2,
                max_subscriptions: 1,
                subscriptions_per_session: 1,
                max_message_bytes: 4096,
                ..Default::default()
            },
            vec![Capability::Read, Capability::Write],
        );
        let (owner, mut output) = authenticate(&host);
        host.subscription(&owner, &query(&host, 2)).unwrap();
        // Keep the initial reply in the output channel, deterministically stalling delivery.
        for id in 3..=6 {
            create(&host, &owner, id);
        }
        {
            let state = host.state.lock().unwrap();
            let entry = state
                .subscriptions
                .entries
                .get(&(owner.clone(), 2))
                .unwrap();
            assert!(entry.observation.is_none());
            assert_eq!(entry.pending.len(), 1);
            assert_eq!(entry.pending[0].operation, op::SUBSCRIPTION_ENDED);
            assert_eq!(state.subscriptions.entries.len(), 1);
        }
        assert_eq!(output.try_recv().unwrap().operation, op::SUBSCRIBE_QUERY);
        host.state.lock().unwrap().flush_subscriptions();
        let terminal = output.try_recv().unwrap();
        let fields = protocol::into_tuple(
            host.protocol
                .decode_body(&protocol::subscription_ended_type(), &terminal.body)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(fields[0], Value::U64(2));
        assert_eq!(fields[2], Value::String("resync_required".into()));
        assert_eq!(fields[3], Value::String("slow_consumer".into()));
        assert!(host.state.lock().unwrap().subscriptions.entries.is_empty());
        host.subscription(&owner, &query(&host, 7)).unwrap();
        let initial = output.try_recv().unwrap();
        let fields = protocol::into_tuple(
            host.protocol
                .decode_body(
                    &protocol::subscription_snapshot_type(protocol::query_result_type()),
                    &initial.body,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(fields[1], Value::U64(0));
        let snapshot = protocol::into_tuple(fields[2].clone()).unwrap();
        assert_eq!(protocol::into_list(snapshot[1].clone()).unwrap().len(), 4);
        assert!(host.state.lock().unwrap().sessions.contains_key(&owner));
    }

    #[test]
    fn cancellation_discards_pending_updates_and_ack_fences_already_queued_frames() {
        let host = host(
            ServerConfig {
                output_queue: 1,
                ..Default::default()
            },
            vec![Capability::Read, Capability::Write],
        );
        let (owner, mut output) = authenticate(&host);
        host.subscription(&owner, &query(&host, 2)).unwrap();
        output.try_recv().unwrap();
        create(&host, &owner, 3); // Reaches the shared output channel.
        create(&host, &owner, 4); // Remains pending inside this subscription.
        assert_eq!(
            cancel(&host, &owner, 5, 2).unwrap_err().code,
            "output_limit"
        );
        assert_eq!(host.state.lock().unwrap().subscriptions.entries.len(), 1);
        assert_eq!(output.try_recv().unwrap().operation, op::QUERY_CHANGED);
        cancel(&host, &owner, 6, 2).unwrap();
        let reply = output.try_recv().unwrap();
        assert_eq!(reply.operation, op::UNSUBSCRIBE);
        assert_eq!(
            host.protocol
                .decode_body(&primitive("bool"), &reply.body)
                .unwrap(),
            Value::Bool(true)
        );
        create(&host, &owner, 7);
        host.state.lock().unwrap().flush_subscriptions();
        assert!(output.try_recv().is_err());
        assert!(host.state.lock().unwrap().subscriptions.entries.is_empty());
    }

    fn event_host() -> (
        Host,
        Vec<u8>,
        Vec<u8>,
        mpsc::Receiver<Envelope>,
        EventSource,
    ) {
        use crate::PluginLifecycleStatus;
        use framework_schema::{SchemaSource, compile_packages};
        let host = host(
            ServerConfig {
                output_queue: 1,
                subscription_queue: 2,
                max_message_bytes: 4096,
                max_subscriptions: 1,
                subscriptions_per_session: 1,
                ..Default::default()
            },
            vec![Capability::Read, Capability::Write, Capability::Execute],
        );
        let (publisher, _) = authenticate(&host);
        let (reader, output) = authenticate(&host);
        let packages = compile_packages(&[SchemaSource {
            name: "event-queue.framework",
            text: "package test:queue@1.0.0; behaviour source { changed: event<u64>; }",
        }])
        .unwrap();
        let fingerprint = packages.packages()[0].fingerprint().to_owned();
        let entity = {
            let mut state = host.state.lock().unwrap();
            let world_id = state.worlds[&1];
            let world = state.store.world_mut(world_id).unwrap();
            world.install_packages(&packages).unwrap();
            let entity = world.create_entity().unwrap();
            world
                .attach_behaviour(entity, "test:queue@1.0.0/source")
                .unwrap();
            let connection = world.connect_execution().unwrap();
            let executable = world.executable_type("test:queue@1.0.0/source").unwrap();
            world
                .register_implementation(connection, &executable)
                .unwrap();
            let request = world.start().unwrap();
            world
                .report_lifecycle(connection, request, PluginLifecycleStatus::Ready)
                .unwrap();
            state
                .sessions
                .get_mut(&publisher)
                .unwrap()
                .connections
                .insert(1, connection);
            entity.id().to_u64()
        };
        let source = EventSource {
            target: 0,
            entity: Some(entity),
            concrete: "test:queue@1.0.0/source".into(),
            fingerprint: fingerprint.clone(),
            contract: "test:queue@1.0.0/source".into(),
            contract_fingerprint: fingerprint,
            event: "changed".into(),
        };
        (host, publisher, reader, output, source)
    }
    fn subscribe_event(host: &Host, reader: &[u8], id: u64, source: &EventSource) {
        let request = host
            .protocol
            .request(
                id,
                Some(1),
                op::SUBSCRIBE_EVENT,
                &protocol::event_source_type(),
                &source.value(),
            )
            .unwrap();
        host.subscription(reader, &request).unwrap();
    }
    fn publish_event(host: &Host, publisher: &[u8], id: u64, source: &EventSource, value: u8) {
        let request = host
            .protocol
            .request(
                id,
                Some(1),
                op::PUBLISH_EVENT,
                &protocol::publish_event_type(),
                &tuple(vec![source.value(), Value::Bytes(vec![value])]),
            )
            .unwrap();
        assert_eq!(
            host.publish_event(publisher, &request).unwrap().kind,
            Kind::Reply
        );
    }

    #[test]
    fn stalled_event_feed_has_one_unrecoverable_gap_and_new_feeds_receive_only_future_events() {
        let (host, publisher, reader, mut output, source) = event_host();
        subscribe_event(&host, &reader, 2, &source);
        // The subscribe acknowledgement keeps the output queue full; no network timing is involved.
        for id in 2..=5 {
            publish_event(&host, &publisher, id, &source, 7);
        }
        {
            let state = host.state.lock().unwrap();
            let entry = state
                .subscriptions
                .entries
                .get(&(reader.clone(), 2))
                .unwrap();
            assert!(entry.observation.is_none());
            assert_eq!(entry.pending.len(), 1);
            assert_eq!(entry.pending[0].operation, op::SUBSCRIPTION_ENDED);
        }
        assert_eq!(output.try_recv().unwrap().operation, op::SUBSCRIBE_EVENT);
        host.state.lock().unwrap().flush_subscriptions();
        let terminal = output.try_recv().unwrap();
        let fields = protocol::into_tuple(
            host.protocol
                .decode_body(&protocol::subscription_ended_type(), &terminal.body)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            fields[2..],
            [
                Value::String("event_gap".into()),
                Value::String("slow_consumer".into())
            ]
        );
        assert!(host.state.lock().unwrap().subscriptions.entries.is_empty());
        publish_event(&host, &publisher, 6, &source, 8);
        subscribe_event(&host, &reader, 3, &source);
        output.try_recv().unwrap();
        publish_event(&host, &publisher, 7, &source, 9);
        let delivered = output.try_recv().unwrap();
        let fields = protocol::into_tuple(
            host.protocol
                .decode_body(&protocol::event_notification_type(), &delivered.body)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            fields,
            vec![Value::U64(3), Value::U64(1), Value::Bytes(vec![9])]
        );
    }

    #[test]
    fn event_sequence_exhaustion_ends_with_gap_without_wrapping_or_reacting_to_world_mutations() {
        let (host, publisher, reader, mut output, source) = event_host();
        subscribe_event(&host, &reader, 2, &source);
        output.try_recv().unwrap();
        host.state
            .lock()
            .unwrap()
            .subscriptions
            .entries
            .get_mut(&(reader.clone(), 2))
            .unwrap()
            .sequence = u64::MAX;
        create(&host, &publisher, 2); // Must not turn an event subscription into a state resync.
        assert!(output.try_recv().is_err());
        publish_event(&host, &publisher, 3, &source, 7);
        let terminal = output.try_recv().unwrap();
        assert_eq!(terminal.operation, op::SUBSCRIPTION_ENDED);
        let fields = protocol::into_tuple(
            host.protocol
                .decode_body(&protocol::subscription_ended_type(), &terminal.body)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(fields[1], Value::U64(u64::MAX));
        assert_eq!(fields[2], Value::String("event_gap".into()));
        assert!(host.state.lock().unwrap().subscriptions.entries.is_empty());
    }

    #[test]
    fn global_admission_disconnect_cleanup_and_read_capability_are_enforced() {
        let host = host(
            ServerConfig {
                max_subscriptions: 1,
                subscriptions_per_session: 1,
                ..Default::default()
            },
            vec![Capability::Read, Capability::Write],
        );
        let (a, mut output_a) = authenticate(&host);
        let (b, mut output_b) = authenticate(&host);
        host.subscription(&a, &query(&host, 2)).unwrap();
        assert_eq!(
            host.subscription(&b, &query(&host, 2)).unwrap_err().code,
            "subscription_limit"
        );
        host.state.lock().unwrap().disconnect(&a);
        host.subscription(&b, &query(&host, 3)).unwrap();
        assert_eq!(output_b.try_recv().unwrap().operation, op::SUBSCRIBE_QUERY);
        // The old reply may be buffered locally, but its registration has been removed.
        output_a.try_recv().unwrap();
        assert_eq!(host.state.lock().unwrap().subscriptions.entries.len(), 1);
        let host = self::host(ServerConfig::default(), vec![Capability::Write]);
        let (owner, _) = authenticate(&host);
        assert_eq!(
            host.subscription(&owner, &query(&host, 2))
                .unwrap_err()
                .code,
            "forbidden"
        );
        assert!(host.state.lock().unwrap().subscriptions.entries.is_empty());
    }
}
