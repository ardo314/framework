#![doc = include_str!("../../../../docs/streams.md")]

use super::*;
use crate::streams::Key;
use framework_runtime_core::{CallValue, EncodingLimits, World};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};

/// Stream endpoint/lifetime failures. Application item result types remain ordinary typed values.
#[derive(Debug, thiserror::Error)]
pub enum StreamError {
    #[error(transparent)]
    Peer(#[from] PeerError),
    #[error("stream ended: {0}")]
    Ended(String),
    #[error("stream operation failed: {0}")]
    Operation(String),
    #[error("stream endpoint is already taken")]
    Taken,
    #[error("stream item exceeds its byte limit")]
    Limit,
    #[error("typed stream value: {0}")]
    Value(String),
}
enum Packet {
    Data(Vec<u8>),
    End(Option<String>),
}
enum Endpoint {
    Sender {
        credit: Arc<Semaphore>,
        granted: u64,
        taken: bool,
        max_bytes: usize,
        window: usize,
    },
    Receiver {
        tx: mpsc::Sender<Packet>,
        rx: Option<mpsc::Receiver<Packet>>,
        sequence: u64,
        max_bytes: usize,
        ended: bool,
    },
}
struct ScopeState {
    world: u64,
    terminal: watch::Sender<Option<String>>,
}
#[derive(Default)]
struct HubState {
    withdrawals: BTreeSet<(u64, Key)>,
    controls: BTreeMap<(u64, Key, u16), u64>,
    scopes: BTreeMap<(u64, u8), ScopeState>,
    endpoints: BTreeMap<(Key, u8), Endpoint>,
}
pub(super) struct Hub {
    state: Mutex<HubState>,
    changed: watch::Sender<()>,
}
impl Hub {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(HubState::default()),
            changed: watch::channel(()).0,
        }
    }
    pub fn scope(
        &self,
        peer: Peer,
        world: u64,
        call: u64,
        role: u8,
    ) -> Result<StreamScope, PeerError> {
        let mut peer = peer;
        peer.lease = Some(peer.weak_lease.upgrade().ok_or(PeerError::Closed)?);
        let mut state = self.state.lock().map_err(|_| PeerError::Closed)?;
        if role > 1 || call == 0 {
            return Err(PeerError::Protocol);
        }
        if !state.scopes.contains_key(&(call, role)) && state.scopes.len() >= peer.max_scopes {
            return Err(PeerError::Limit);
        }
        let scope = state
            .scopes
            .entry((call, role))
            .or_insert_with(|| ScopeState {
                world,
                terminal: watch::channel(None).0,
            });
        if scope.world != world {
            return Err(PeerError::Protocol);
        }
        Ok(StreamScope {
            peer,
            world,
            call,
            role,
            terminal: scope.terminal.subscribe(),
        })
    }
    pub fn has_scope(&self, world: Option<u64>, call: u64, role: u8) -> bool {
        self.state
            .lock()
            .ok()
            .and_then(|s| s.scopes.get(&(call, role)).map(|s| Some(s.world) == world))
            .unwrap_or(false)
    }
    pub fn end(&self, world: u64, call: u64, role: u8, reason: String) -> Result<(), PeerError> {
        let mut state = self.state.lock().map_err(|_| PeerError::Closed)?;
        if state
            .scopes
            .get(&(call, role))
            .is_some_and(|s| s.world != world)
        {
            return Err(PeerError::Protocol);
        }
        if let Some(scope) = state.scopes.remove(&(call, role)) {
            scope.terminal.send_replace(Some(reason));
        }
        state
            .endpoints
            .retain(|(key, local), _| key.call != call || *local != role);
        self.changed.send_replace(());
        Ok(())
    }
    pub fn withdraw(&self, world: u64, key: Key) {
        if let Ok(mut state) = self.state.lock() {
            if state.scopes.keys().any(|(call, _)| *call == key.call) {
                state.withdrawals.insert((world, key));
            }
        }
    }
    pub fn withdrawals(&self) -> Vec<(u64, Key)> {
        self.state
            .lock()
            .map(|mut state| std::mem::take(&mut state.withdrawals).into_iter().collect())
            .unwrap_or_default()
    }
    pub fn replenish(&self, world: u64, key: Key, operation: u16) {
        if let Ok(mut state) = self.state.lock() {
            let count = state.controls.entry((world, key, operation)).or_default();
            *count = count.saturating_add(1);
        }
    }
    pub fn controls(&self) -> Vec<(u64, Key, u16, u64)> {
        self.state
            .lock()
            .map(|mut state| {
                std::mem::take(&mut state.controls)
                    .into_iter()
                    .map(|((world, key, operation), count)| (world, key, operation, count))
                    .collect()
            })
            .unwrap_or_default()
    }
    pub fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            for scope in state.scopes.values() {
                scope
                    .terminal
                    .send_replace(Some("transport_disconnected".into()));
            }
            state.endpoints.clear();
            state.scopes.clear();
            self.changed.send_replace(());
        }
    }
    pub fn receive(
        &self,
        envelope: &Envelope,
        protocol: &Protocol,
        config: &PeerConfig,
    ) -> Result<Option<(u16, Value)>, PeerError> {
        let world = envelope.world.ok_or(PeerError::Protocol)?;
        let shape = match envelope.operation {
            op::STREAM_OPEN => protocol::stream_open_type(),
            op::STREAM_CREDITED => protocol::stream_credit_type(),
            op::STREAM_DATA => protocol::stream_item_type(),
            op::STREAM_EOF => protocol::stream_end_type(),
            _ => return Err(PeerError::Protocol),
        };
        let mut v = protocol::into_tuple(
            protocol
                .decode_body(&shape, &envelope.body)
                .map_err(|_| PeerError::Protocol)?,
        )
        .map_err(|_| PeerError::Protocol)?
        .into_iter();
        let key =
            Key::decode(v.next().ok_or(PeerError::Protocol)?).map_err(|_| PeerError::Protocol)?;
        let role = if envelope.operation == op::STREAM_OPEN {
            protocol::u8_value(v.next()).map_err(|_| PeerError::Protocol)?
        } else if envelope.operation == op::STREAM_CREDITED {
            key.producer
        } else {
            1 - key.producer
        };
        let mut state = self.state.lock().map_err(|_| PeerError::Closed)?;
        if role > 1
            || state
                .scopes
                .get(&(key.call, role))
                .is_none_or(|s| s.world != world)
        {
            return Err(PeerError::Protocol);
        }
        if envelope.operation == op::STREAM_OPEN {
            if state.endpoints.len() >= config.max_streams
                || state.endpoints.contains_key(&(key, role))
            {
                return Err(PeerError::Limit);
            }
            let max_bytes = match v.next() {
                Some(Value::U32(v)) if v > 0 => v as usize,
                _ => return Err(PeerError::Protocol),
            };
            let window = protocol::u16_value(v.next()).map_err(|_| PeerError::Protocol)?;
            if window == 0 || window > 256 || max_bytes > config.max_message_bytes / 2 {
                return Err(PeerError::Protocol);
            }
            let automatic = if role == key.producer {
                state.endpoints.insert(
                    (key, role),
                    Endpoint::Sender {
                        credit: Arc::new(Semaphore::new(0)),
                        granted: 0,
                        taken: false,
                        max_bytes,
                        window: window as usize,
                    },
                );
                None
            } else {
                let count = window.min(config.stream_window) as usize;
                let (tx, rx) = mpsc::channel(count + 1);
                state.endpoints.insert(
                    (key, role),
                    Endpoint::Receiver {
                        tx,
                        rx: Some(rx),
                        sequence: 0,
                        max_bytes,
                        ended: false,
                    },
                );
                Some((
                    op::STREAM_CREDIT,
                    tuple(vec![key.value(), Value::U64(count as u64)]),
                ))
            };
            self.changed.send_replace(());
            return Ok(automatic);
        }
        let endpoint = state
            .endpoints
            .get_mut(&(key, role))
            .ok_or(PeerError::Protocol)?;
        match (envelope.operation, endpoint) {
            (
                op::STREAM_CREDITED,
                Endpoint::Sender {
                    credit,
                    granted,
                    window,
                    ..
                },
            ) => {
                let total = protocol::u64_value(v.next()).map_err(|_| PeerError::Protocol)?;
                let delta = total
                    .checked_sub(*granted)
                    .and_then(|v| usize::try_from(v).ok())
                    .ok_or(PeerError::Protocol)?;
                if delta > *window || credit.available_permits().saturating_add(delta) > *window {
                    return Err(PeerError::Protocol);
                }
                *granted = total;
                credit.add_permits(delta);
            }
            (
                op::STREAM_DATA,
                Endpoint::Receiver {
                    tx,
                    sequence,
                    max_bytes,
                    ended,
                    ..
                },
            ) => {
                let next = protocol::u64_value(v.next()).map_err(|_| PeerError::Protocol)?;
                let bytes = protocol::bytes_value(v.next()).map_err(|_| PeerError::Protocol)?;
                if *ended || sequence.checked_add(1) != Some(next) || bytes.len() > *max_bytes {
                    return Err(PeerError::Protocol);
                }
                *sequence = next;
                tx.try_send(Packet::Data(bytes))
                    .map_err(|_| PeerError::Limit)?;
            }
            (
                op::STREAM_EOF,
                Endpoint::Receiver {
                    tx,
                    sequence,
                    ended,
                    ..
                },
            ) => {
                let next = protocol::u64_value(v.next()).map_err(|_| PeerError::Protocol)?;
                let reason = match v.next() {
                    Some(Value::Option(v)) => v
                        .map(|v| protocol::text_value(Some(*v)))
                        .transpose()
                        .map_err(|_| PeerError::Protocol)?,
                    _ => return Err(PeerError::Protocol),
                };
                if *ended || sequence.checked_add(1) != Some(next) {
                    return Err(PeerError::Protocol);
                }
                *ended = true;
                tx.try_send(Packet::End(reason))
                    .map_err(|_| PeerError::Limit)?;
            }
            _ => return Err(PeerError::Protocol),
        }
        Ok(None)
    }
}

/// One side of an admitted streaming invocation. Handles are local to this scope/producer.
#[derive(Clone)]
pub struct StreamScope {
    peer: Peer,
    world: u64,
    call: u64,
    role: u8,
    terminal: watch::Receiver<Option<String>>,
}
impl std::fmt::Debug for StreamScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamScope")
            .field("world", &self.world)
            .field("call", &self.call)
            .field("role", &self.role)
            .finish()
    }
}
impl StreamScope {
    pub fn world(&self) -> u64 {
        self.world
    }
    pub fn call(&self) -> u64 {
        self.call
    }
    pub fn role(&self) -> u8 {
        self.role
    }
    pub async fn ended(&self) -> String {
        let mut terminal = self.terminal.clone();
        loop {
            if let Some(reason) = terminal.borrow().clone() {
                return reason;
            }
            if terminal.changed().await.is_err() {
                return "transport_disconnected".into();
            }
        }
    }
    pub fn reason(&self) -> Option<String> {
        self.terminal.borrow().clone()
    }
    async fn claim<T>(
        &self,
        id: u64,
        producer: u8,
        mut take: impl FnMut(&mut Endpoint, Key) -> Result<T, StreamError>,
    ) -> Result<T, StreamError> {
        if id == 0 {
            return Err(StreamError::Limit);
        }
        let key = Key {
            call: self.call,
            producer,
            id,
        };
        let mut changed = self.peer.streams.changed.subscribe();
        let mut terminal = self.terminal.clone();
        loop {
            if let Some(reason) = terminal.borrow().clone() {
                return Err(StreamError::Ended(reason));
            }
            {
                let mut state = self
                    .peer
                    .streams
                    .state
                    .lock()
                    .map_err(|_| PeerError::Closed)?;
                if let Some(endpoint) = state.endpoints.get_mut(&(key, self.role)) {
                    return take(endpoint, key);
                }
            }
            tokio::select! { _ = changed.changed() => {}, _ = terminal.changed() => {} }
        }
    }
    /// Takes this invocation side's producer endpoint once it is declared by a call value.
    pub async fn sender(&self, id: u64) -> Result<StreamSender, StreamError> {
        self.claim(id, self.role, |endpoint, key| match endpoint {
            Endpoint::Sender {
                credit,
                taken,
                max_bytes,
                ..
            } => {
                if *taken {
                    return Err(StreamError::Taken);
                }
                *taken = true;
                Ok(StreamSender {
                    scope: self.clone(),
                    key,
                    credit: credit.clone(),
                    sequence: 0,
                    max_bytes: *max_bytes,
                    done: false,
                    uncertain: false,
                })
            }
            _ => Err(PeerError::Protocol.into()),
        })
        .await
    }
    /// Takes the other invocation side's channel receiver once, waiting for its declaration.
    pub async fn receiver(&self, id: u64) -> Result<StreamReceiver, StreamError> {
        self.claim(id, 1 - self.role, |endpoint, key| match endpoint {
            Endpoint::Receiver { rx, .. } => Ok(StreamReceiver {
                scope: self.clone(),
                key,
                receiver: rx.take().ok_or(StreamError::Taken)?,
                done: false,
            }),
            _ => Err(PeerError::Protocol.into()),
        })
        .await
    }
    async fn operation(
        &self,
        operation: u16,
        shape: &ValueType,
        value: &Value,
    ) -> Result<(), StreamError> {
        let reply = self
            .peer
            .request(Some(self.world), operation, shape, value)
            .await?;
        if reply.kind != Kind::Reply {
            let fields = protocol::into_tuple(
                self.peer
                    .protocol
                    .decode_body(&types(vec![text(), text()]), &reply.body)
                    .map_err(|_| PeerError::Protocol)?,
            )
            .map_err(|_| PeerError::Protocol)?;
            return Err(StreamError::Operation(format!("{fields:?}")));
        }
        Ok(())
    }
    fn withdraw(&self, key: Key) {
        self.peer.streams.withdraw(self.world, key);
    }
}

struct SendFence {
    scope: StreamScope,
    key: Key,
    armed: bool,
}
impl Drop for SendFence {
    fn drop(&mut self) {
        if self.armed {
            self.scope.withdraw(self.key);
        }
    }
}
/// Exclusive producer endpoint. send waits for receiver credit without blocking socket reads.
pub struct StreamSender {
    scope: StreamScope,
    key: Key,
    credit: Arc<Semaphore>,
    sequence: u64,
    max_bytes: usize,
    done: bool,
    uncertain: bool,
}
impl StreamSender {
    pub async fn send(&mut self, encoded: Vec<u8>) -> Result<(), StreamError> {
        if self.uncertain {
            self.scope.withdraw(self.key);
            return Err(StreamError::Ended("previous send was interrupted".into()));
        }
        if encoded.len() > self.max_bytes {
            return Err(StreamError::Limit);
        }
        let mut terminal = self.scope.terminal.clone();
        if let Some(reason) = terminal.borrow().clone() {
            return Err(StreamError::Ended(reason));
        }
        let permit = tokio::select! {
            permit = self.credit.clone().acquire_owned() => permit.map_err(|_| PeerError::Closed)?,
            _ = terminal.changed() => return Err(StreamError::Ended(terminal.borrow().clone().unwrap_or_else(|| "closed".into()))),
        };
        let sequence = self.sequence.checked_add(1).ok_or(StreamError::Limit)?;
        self.uncertain = true;
        permit.forget();
        let mut fence = SendFence {
            scope: self.scope.clone(),
            key: self.key,
            armed: true,
        };
        let shape = protocol::stream_item_type();
        let value = tuple(vec![
            self.key.value(),
            Value::U64(sequence),
            Value::Bytes(encoded),
        ]);
        let operation = self.scope.operation(op::STREAM_ITEM, &shape, &value);
        tokio::pin!(operation);
        tokio::select! {
            result = &mut operation => result?,
            _ = terminal.changed() => return Err(StreamError::Ended(terminal.borrow().clone().unwrap_or_else(|| "closed".into()))),
        }
        fence.armed = false;
        self.uncertain = false;
        self.sequence = sequence;
        Ok(())
    }
    pub async fn send_value(
        &mut self,
        world: &World,
        element: &ValueType,
        value: &Value,
    ) -> Result<(), StreamError> {
        let bytes = world
            .call_value_codec(EncodingLimits {
                max_bytes: self.max_bytes,
                ..Default::default()
            })
            .and_then(|codec| codec.encode(element, value))
            .map_err(|e| StreamError::Value(e.to_string()))?;
        self.send(bytes).await
    }
    pub async fn close(mut self) -> Result<(), StreamError> {
        self.finish(None).await
    }
    pub async fn fail(mut self, reason: String) -> Result<(), StreamError> {
        self.finish(Some(reason)).await
    }
    async fn finish(&mut self, reason: Option<String>) -> Result<(), StreamError> {
        let sequence = self.sequence.checked_add(1).ok_or(StreamError::Limit)?;
        self.scope
            .operation(
                op::STREAM_END,
                &protocol::stream_end_type(),
                &tuple(vec![
                    self.key.value(),
                    Value::U64(sequence),
                    protocol::optional(reason.map(Value::String)),
                ]),
            )
            .await?;
        self.done = true;
        Ok(())
    }
}
impl Drop for StreamSender {
    fn drop(&mut self) {
        if !self.done {
            self.scope.withdraw(self.key);
        }
    }
}
/// Exclusive consumer endpoint. Pulling an item replenishes one receiver credit.
pub struct StreamReceiver {
    scope: StreamScope,
    key: Key,
    receiver: mpsc::Receiver<Packet>,
    done: bool,
}
impl StreamReceiver {
    pub async fn recv(&mut self) -> Result<Option<Vec<u8>>, StreamError> {
        if self.done {
            return Ok(None);
        }
        let mut terminal = self.scope.terminal.clone();
        if let Some(reason) = terminal.borrow().clone() {
            return Err(StreamError::Ended(reason));
        }
        let packet = tokio::select! {
            biased;
            _ = terminal.changed() => return Err(StreamError::Ended(terminal.borrow().clone().unwrap_or_else(|| "closed".into()))),
            packet = self.receiver.recv() => packet.ok_or(PeerError::Closed)?,
        };
        match packet {
            Packet::Data(data) => {
                self.scope
                    .peer
                    .streams
                    .replenish(self.scope.world, self.key, op::STREAM_CREDIT);
                Ok(Some(data))
            }
            Packet::End(reason) => {
                self.scope
                    .peer
                    .streams
                    .replenish(self.scope.world, self.key, op::STREAM_FINISH);
                self.done = true;
                match reason {
                    Some(reason) => Err(StreamError::Ended(reason)),
                    None => Ok(None),
                }
            }
        }
    }
    pub async fn recv_value(
        &mut self,
        world: &World,
        element: &ValueType,
    ) -> Result<Option<CallValue>, StreamError> {
        self.recv()
            .await?
            .map(|bytes| {
                world
                    .call_value_codec(EncodingLimits::default())
                    .and_then(|codec| codec.decode(element, &bytes))
                    .map_err(|e| StreamError::Value(e.to_string()))
            })
            .transpose()
    }
    pub async fn cancel(mut self) -> Result<(), StreamError> {
        self.scope
            .operation(
                op::STREAM_CANCEL,
                &types(vec![protocol::stream_key_type()]),
                &tuple(vec![self.key.value()]),
            )
            .await?;
        self.done = true;
        Ok(())
    }
}
impl Drop for StreamReceiver {
    fn drop(&mut self) {
        if !self.done {
            self.scope.withdraw(self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer() -> (Peer, mpsc::Receiver<Command>) {
        let (commands, receiver) = mpsc::channel(2);
        let lease = Arc::new(());
        (
            Peer {
                bulk: None,
                bulk_threshold: 512 * 1024,
                commands,
                slots: Arc::new(Semaphore::new(1)),
                controls: Arc::new(Semaphore::new(1)),
                stream_slots: Arc::new(Semaphore::new(1)),
                protocol: Arc::new(Protocol::new(4096).unwrap()),
                session: vec![1].into(),
                capabilities: Arc::new(BTreeSet::new()),
                worlds: vec![1].into(),
                streams: Arc::new(Hub::new()),
                max_scopes: 4,
                weak_lease: Arc::downgrade(&lease),
                lease: Some(lease),
            },
            receiver,
        )
    }

    #[tokio::test]
    async fn dropping_an_in_flight_send_withdraws_its_scope_without_refunding_spent_credit() {
        let (peer, mut commands) = peer();
        let scope = peer.streams.scope(peer.clone(), 1, 1, 0).unwrap();
        let key = Key {
            call: 1,
            producer: 0,
            id: 1,
        };
        let credit = Arc::new(Semaphore::new(1));
        let mut sender = StreamSender {
            scope,
            key,
            credit: credit.clone(),
            sequence: 0,
            max_bytes: 8,
            done: false,
            uncertain: false,
        };
        let mut send = Box::pin(sender.send(vec![1]));
        assert!(futures_util::poll!(send.as_mut()).is_pending());
        // The socket command is now queued, but whether a remote endpoint accepted it is unknown.
        assert!(matches!(
            commands.try_recv().unwrap(),
            Command::Request {
                operation: op::STREAM_ITEM,
                ..
            }
        ));
        drop(send);
        assert_eq!(credit.available_permits(), 0);
        assert_eq!(peer.streams.withdrawals(), vec![(1, key)]);
        assert!(sender.send(vec![2]).await.is_err());
    }

    #[tokio::test]
    async fn cancelling_a_receive_wait_preserves_the_next_item_and_replenishes_only_after_pull() {
        let (peer, _commands) = peer();
        let scope = peer.streams.scope(peer.clone(), 1, 1, 1).unwrap();
        let key = Key {
            call: 1,
            producer: 0,
            id: 1,
        };
        let (tx, rx) = mpsc::channel(2);
        let mut receiver = StreamReceiver {
            scope,
            key,
            receiver: rx,
            done: false,
        };
        let mut wait = Box::pin(receiver.recv());
        assert!(futures_util::poll!(wait.as_mut()).is_pending());
        drop(wait);
        assert!(peer.streams.controls().is_empty());
        tx.try_send(Packet::Data(vec![7]))
            .unwrap_or_else(|_| panic!("test queue full"));
        assert_eq!(receiver.recv().await.unwrap(), Some(vec![7]));
        assert_eq!(
            peer.streams.controls(),
            vec![(1, key, op::STREAM_CREDIT, 1)]
        );
    }
}
