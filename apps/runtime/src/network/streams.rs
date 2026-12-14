//! Invocation-owned typed channels with bounded receiver credit and fair queued forwarding.
use crate::network::{
    Capability, ServerConfig,
    protocol::{self, Envelope, Kind, Protocol, ProtocolError, op, tuple, types},
    routing::{CallSet, Delivery},
    state::{Host, Session},
    subscriptions::frame,
};
use crate::{EncodingLimits, StreamValue, Value, World};
use framework_schema::ValueType;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key {
    pub call: u64,
    pub producer: u8,
    pub id: u64,
}
impl Key {
    pub fn value(self) -> Value {
        tuple(vec![
            Value::U64(self.call),
            Value::U8(self.producer),
            Value::U64(self.id),
        ])
    }
    pub fn decode(value: Value) -> Result<Self, ProtocolError> {
        let mut v = protocol::into_tuple(value)?.into_iter();
        let key = Self {
            call: protocol::u64_value(v.next())?,
            producer: protocol::u8_value(v.next())?,
            id: protocol::u64_value(v.next())?,
        };
        if key.call == 0 || key.id == 0 || key.producer > 1 {
            return Err(ProtocolError::malformed());
        }
        Ok(key)
    }
}
struct Scope {
    world: u64,
    peers: [Vec<u8>; 2],
    seen: BTreeSet<(u8, u64)>,
}
struct Channel {
    element: ValueType,
    opened: [bool; 2],
    granted: u64,
    notified: u64,
    sequence: u64,
    ended: bool,
    end_delivered: bool,
    pending: VecDeque<Envelope>,
}
pub(crate) struct Streams {
    scopes: BTreeMap<u64, Scope>,
    channels: BTreeMap<Key, Channel>,
    protocol: Arc<Protocol>,
    config: ServerConfig,
    cursor: Option<Key>,
}
impl Streams {
    pub fn new(protocol: Arc<Protocol>, config: ServerConfig) -> Self {
        Self {
            scopes: BTreeMap::new(),
            channels: BTreeMap::new(),
            protocol,
            config,
            cursor: None,
        }
    }
    pub fn limits(&self) -> EncodingLimits {
        EncodingLimits {
            max_bytes: self
                .config
                .max_stream_item_bytes
                .min(self.config.max_message_bytes / 2),
            max_array_len: 4096,
            max_items: 32768,
            ..Default::default()
        }
    }
    pub fn check(
        &self,
        call: u64,
        producer: u8,
        bindings: &[StreamValue],
    ) -> Result<(), ProtocolError> {
        let seen = self.scopes.get(&call).map(|s| &s.seen);
        let mut ids = BTreeSet::new();
        if self.channels.len().saturating_add(bindings.len()) > self.config.max_streams
            || seen.map_or(0, BTreeSet::len).saturating_add(bindings.len())
                > self.config.streams_per_call
        {
            return Err(ProtocolError::new(
                "stream_limit",
                "stream admission limit exceeded",
            ));
        }
        for binding in bindings {
            if binding.id == 0
                || !ids.insert(binding.id)
                || seen.is_some_and(|s| s.contains(&(producer, binding.id)))
            {
                return Err(ProtocolError::new(
                    "stream_handle",
                    "duplicate, retired or invalid stream handle",
                ));
            }
        }
        Ok(())
    }
    pub fn create_scope(
        &mut self,
        call: u64,
        world: u64,
        caller: &[u8],
        callee: &[u8],
        request: u64,
    ) -> Result<Vec<Delivery>, ProtocolError> {
        let mut deliveries = Vec::new();
        for (role, peer) in [caller, callee].into_iter().enumerate() {
            deliveries.push(Delivery {
                session: peer.to_vec(),
                envelope: frame(
                    &self.protocol,
                    Kind::Notification,
                    0,
                    world,
                    op::STREAM_SCOPE,
                    &protocol::stream_scope_type(),
                    &tuple(vec![
                        Value::U64(if role == 0 { request } else { 0 }),
                        Value::U64(call),
                        Value::U8(role as u8),
                    ]),
                ),
            });
        }
        self.scopes.insert(
            call,
            Scope {
                world,
                peers: [caller.to_vec(), callee.to_vec()],
                seen: BTreeSet::new(),
            },
        );
        Ok(deliveries)
    }
    pub fn register(
        &mut self,
        call: u64,
        producer: u8,
        bindings: Vec<StreamValue>,
    ) -> Result<(), ProtocolError> {
        self.check(call, producer, &bindings)?;
        let scope = self
            .scopes
            .get_mut(&call)
            .ok_or_else(ProtocolError::malformed)?;
        for binding in bindings {
            scope.seen.insert((producer, binding.id));
            self.channels.insert(
                Key {
                    call,
                    producer,
                    id: binding.id,
                },
                Channel {
                    element: binding.element,
                    opened: [false; 2],
                    granted: 0,
                    notified: 0,
                    sequence: 0,
                    ended: false,
                    end_delivered: false,
                    pending: VecDeque::new(),
                },
            );
        }
        Ok(())
    }
    pub fn reconcile(&mut self, calls: &mut CallSet) -> Vec<Delivery> {
        let mut retired = Vec::new();
        for id in self.scopes.keys() {
            match calls.entries.get(id) {
                None => retired.push((*id, "call_ended")),
                Some(c) if c.cancelled.is_some() => {
                    retired.push((*id, c.cancel_code.unwrap_or("cancelled")))
                }
                Some(c) if c.response_sent && !self.channels.keys().any(|key| key.call == *id) => {
                    retired.push((*id, "completed"))
                }
                _ => {}
            }
        }
        let mut deliveries = Vec::new();
        for (id, reason) in retired {
            if reason == "completed" {
                calls.entries.remove(&id);
            }
            if let Some(scope) = self.scopes.remove(&id) {
                self.channels.retain(|key, _| key.call != id);
                for (role, peer) in scope.peers.into_iter().enumerate() {
                    deliveries.push(Delivery {
                        session: peer,
                        envelope: frame(
                            &self.protocol,
                            Kind::Notification,
                            0,
                            scope.world,
                            op::STREAM_SCOPE_END,
                            &protocol::stream_scope_end_type(),
                            &tuple(vec![
                                Value::U64(id),
                                Value::U8(role as u8),
                                Value::String(reason.into()),
                            ]),
                        ),
                    });
                }
            }
        }
        deliveries
    }
    pub fn flush(&mut self, sessions: &BTreeMap<Vec<u8>, Session>) {
        // One frame per route per pass, rotating the first route. Reserve a shared output slot for control traffic.
        let mut keys: Vec<_> = self.channels.keys().copied().collect();
        if let Some(cursor) = self.cursor {
            let split = keys.partition_point(|key| *key <= cursor);
            keys.rotate_left(split);
        }
        let item_bytes = self.limits_bytes();
        for key in keys {
            let Some(scope) = self.scopes.get(&key.call) else {
                continue;
            };
            let Some(channel) = self.channels.get_mut(&key) else {
                continue;
            };
            let send = |role: u8, envelope: Envelope| -> Result<(), Envelope> {
                let Some(session) = sessions.get(&scope.peers[role as usize]) else {
                    return Err(envelope);
                };
                if session.output.capacity() <= usize::from(session.output.max_capacity() > 1) {
                    return Err(envelope);
                }
                session
                    .output
                    .try_send(envelope)
                    .map_err(|e| e.into_inner())
            };
            let mut opening = false;
            let mut progress = false;
            for role in 0..=1 {
                if channel.opened[role as usize] {
                    continue;
                }
                opening = true;
                if let Ok(envelope) = frame(
                    &self.protocol,
                    Kind::Notification,
                    0,
                    scope.world,
                    op::STREAM_OPEN,
                    &protocol::stream_open_type(),
                    &tuple(vec![
                        key.value(),
                        Value::U8(role),
                        Value::U32(item_bytes as u32),
                        Value::U16(self.config.stream_window),
                    ]),
                ) {
                    if send(role, envelope).is_ok() {
                        channel.opened[role as usize] = true;
                        self.cursor = Some(key);
                    }
                }
            }
            if opening {
                continue;
            }
            if channel.granted != channel.notified {
                if let Ok(envelope) = frame(
                    &self.protocol,
                    Kind::Notification,
                    0,
                    scope.world,
                    op::STREAM_CREDITED,
                    &protocol::stream_credit_type(),
                    &tuple(vec![key.value(), Value::U64(channel.granted)]),
                ) {
                    if send(key.producer, envelope).is_ok() {
                        channel.notified = channel.granted;
                        progress = true;
                    }
                }
            }
            if let Some(envelope) = channel.pending.pop_front() {
                let end = envelope.operation == op::STREAM_EOF;
                match send(1 - key.producer, envelope) {
                    Ok(()) => {
                        progress = true;
                        if end {
                            channel.end_delivered = true;
                        }
                    }
                    Err(frame) => channel.pending.push_front(frame),
                }
            }
            if progress {
                self.cursor = Some(key);
            }
        }
    }
    fn limits_bytes(&self) -> usize {
        self.config
            .max_stream_item_bytes
            .min(self.config.max_message_bytes / 2)
    }
    fn operation(
        &mut self,
        owner: &[u8],
        request: &Envelope,
        world: &World,
    ) -> Result<Option<u64>, ProtocolError> {
        let shape = match request.operation {
            op::STREAM_CREDIT => protocol::stream_credit_type(),
            op::STREAM_ITEM => protocol::stream_item_type(),
            op::STREAM_END => protocol::stream_end_type(),
            op::STREAM_FINISH | op::STREAM_CANCEL => types(vec![protocol::stream_key_type()]),
            _ => return Err(ProtocolError::malformed()),
        };
        let mut values =
            protocol::into_tuple(self.protocol.decode_body(&shape, &request.body)?)?.into_iter();
        let key = Key::decode(values.next().ok_or_else(ProtocolError::malformed)?)?;
        let scope = self
            .scopes
            .get(&key.call)
            .ok_or_else(|| ProtocolError::new("stream_ended", "stream invocation has ended"))?;
        if request.world != Some(scope.world) {
            return Err(ProtocolError::new(
                "world_context",
                "stream belongs to another world",
            ));
        }
        let role = if matches!(request.operation, op::STREAM_ITEM | op::STREAM_END) {
            key.producer
        } else {
            1 - key.producer
        };
        if scope.peers[role as usize] != owner
            && !(request.operation == op::STREAM_CANCEL
                && scope.peers.iter().any(|peer| peer == owner))
        {
            return Err(ProtocolError::new(
                "stream_not_owned",
                "stream endpoint belongs to another session",
            ));
        }
        let channel = self.channels.get(&key).ok_or_else(|| {
            ProtocolError::new("stream_ended", "unknown or retired stream handle")
        })?;
        match request.operation {
            op::STREAM_CREDIT => {
                let count = protocol::u64_value(values.next())?;
                let granted = channel.granted.checked_add(count).ok_or_else(|| {
                    ProtocolError::new("stream_credit", "credit counter exhausted")
                })?;
                if count == 0
                    || granted.saturating_sub(channel.sequence)
                        > u64::from(self.config.stream_window)
                {
                    return Err(ProtocolError::new(
                        "stream_credit",
                        "receiver credit exceeds the window",
                    ));
                }
                if let Some(channel) = self.channels.get_mut(&key) {
                    channel.granted = granted;
                }
            }
            op::STREAM_ITEM => {
                let sequence = protocol::u64_value(values.next())?;
                let bytes = protocol::bytes_value(values.next())?;
                if channel.ended || channel.sequence.checked_add(1) != Some(sequence) {
                    return Err(ProtocolError::new(
                        "stream_order",
                        "stream sequence is not next",
                    ));
                }
                if channel.granted <= channel.sequence {
                    return Err(ProtocolError::new(
                        "stream_credit",
                        "sender must wait for receiver credit",
                    ));
                }
                let decoded = world
                    .call_value_codec(self.limits())
                    .and_then(|codec| {
                        codec
                            .with_stream_limit(self.config.streams_per_call)
                            .decode(&channel.element, &bytes)
                    })
                    .map_err(|e| ProtocolError::new("invalid_stream_item", e.to_string()))?;
                self.check(key.call, key.producer, &decoded.streams)?;
                let envelope = frame(
                    &self.protocol,
                    Kind::Notification,
                    0,
                    scope.world,
                    op::STREAM_DATA,
                    &protocol::stream_item_type(),
                    &tuple(vec![key.value(), Value::U64(sequence), Value::Bytes(bytes)]),
                )?;
                self.register(key.call, key.producer, decoded.streams)?;
                if let Some(channel) = self.channels.get_mut(&key) {
                    channel.sequence = sequence;
                    channel.pending.push_back(envelope);
                }
            }
            op::STREAM_END => {
                let sequence = protocol::u64_value(values.next())?;
                let reason = values.next().ok_or_else(ProtocolError::malformed)?;
                if !matches!(&reason, Value::Option(v) if v.as_ref().is_none_or(|v| matches!(v.as_ref(), Value::String(s) if s.len() <= 256)))
                {
                    return Err(ProtocolError::malformed());
                }
                if channel.ended || channel.sequence.checked_add(1) != Some(sequence) {
                    return Err(ProtocolError::new(
                        "stream_order",
                        "invalid stream end sequence",
                    ));
                }
                let envelope = frame(
                    &self.protocol,
                    Kind::Notification,
                    0,
                    scope.world,
                    op::STREAM_EOF,
                    &protocol::stream_end_type(),
                    &tuple(vec![key.value(), Value::U64(sequence), reason]),
                )?;
                if let Some(channel) = self.channels.get_mut(&key) {
                    channel.ended = true;
                    channel.pending.push_back(envelope);
                }
            }
            op::STREAM_FINISH => {
                if !channel.end_delivered {
                    return Err(ProtocolError::new(
                        "stream_order",
                        "EOF has not been delivered",
                    ));
                }
                self.channels.remove(&key);
            }
            op::STREAM_CANCEL => return Ok(Some(key.call)),
            _ => return Err(ProtocolError::malformed()),
        }
        Ok(None)
    }
}
impl Host {
    pub fn stream_operation(
        &self,
        owner: &[u8],
        request: &Envelope,
    ) -> Result<Envelope, ProtocolError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ProtocolError::new("internal", "state unavailable"))?;
        state.maintain_calls(std::time::Instant::now());
        let session = state
            .sessions
            .get_mut(owner)
            .ok_or_else(|| ProtocolError::new("invalid_session", "session has ended"))?;
        session.accept(request)?;
        if !session.capabilities.contains(&Capability::Invoke)
            && !session.capabilities.contains(&Capability::Execute)
        {
            return Err(ProtocolError::new(
                "forbidden",
                "invocation or execution capability required",
            ));
        }
        let handle = request
            .world
            .filter(|w| session.worlds.contains(w))
            .ok_or_else(|| ProtocolError::new("world_forbidden", "world not authorized"))?;
        let crate::network::state::State {
            streams,
            store,
            worlds,
            ..
        } = &mut *state;
        let world = store
            .world(*worlds.get(&handle).ok_or_else(ProtocolError::malformed)?)
            .map_err(crate::network::operations::core)?;
        let cancel = streams.operation(owner, request, world)?;
        if let Some(call) = cancel {
            let (_, deliveries) =
                state
                    .calls
                    .cancel(call, "stream_cancelled", std::time::Instant::now());
            state.deliver(deliveries);
        }
        let reply = frame(
            &self.protocol,
            Kind::Reply,
            request.id,
            handle,
            request.operation,
            &types(vec![]),
            &tuple(vec![]),
        )?;
        state.reconcile_streams();
        Ok(reply)
    }
}
