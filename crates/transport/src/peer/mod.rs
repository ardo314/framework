//! Low-level duplex Rust peer; generated and ergonomic world SDKs remain separate.
mod driver;

use crate::{
    Capability, Invocation,
    config::valid_token,
    protocol::{self, Envelope, Kind, Protocol, bytes, list, op, primitive, text, tuple, types},
};
use framework_runtime_core::Value;
use framework_schema::ValueType;
use futures_util::{SinkExt, StreamExt};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch},
    time::timeout,
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};

/// Local queue and wait bounds for the native duplex transport driver.
#[derive(Debug, Clone)]
pub struct PeerConfig {
    pub max_message_bytes: usize,
    pub max_pending: usize,
    pub max_incoming: usize,
    pub event_queue: usize,
    pub write_queue: usize,
    pub request_timeout: Duration,
    pub io_timeout: Duration,
    pub poll_interval: Duration,
    pub origin: Option<String>,
}
impl Default for PeerConfig {
    fn default() -> Self {
        Self {
            max_message_bytes: 1024 * 1024,
            max_pending: 32,
            max_incoming: 64,
            event_queue: 64,
            write_queue: 128,
            request_timeout: Duration::from_secs(35),
            io_timeout: Duration::from_secs(10),
            poll_interval: Duration::from_millis(5),
            origin: None,
        }
    }
}
impl PeerConfig {
    fn validate(&self) -> Result<(), PeerError> {
        if !(4096..=16 * 1024 * 1024).contains(&self.max_message_bytes)
            || [
                self.max_pending,
                self.max_incoming,
                self.event_queue,
                self.write_queue,
            ]
            .iter()
            .any(|v| *v == 0 || *v > 4096)
            || [self.request_timeout, self.io_timeout, self.poll_interval]
                .iter()
                .any(|d| d.is_zero() || *d > Duration::from_secs(3600))
        {
            return Err(PeerError::Limit);
        }
        Ok(())
    }
}

/// Driver/connection failures. Framework operation errors remain correlated envelopes.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum PeerError {
    #[error("transport is closed")]
    Closed,
    #[error("transport connection or I/O failed")]
    Transport,
    #[error("protocol validation failed")]
    Protocol,
    #[error("authentication or profile negotiation failed")]
    Handshake,
    #[error("local peer capacity exhausted")]
    Limit,
    #[error("local request wait timed out")]
    Timeout,
}

/// Cooperative cancellation for an admitted implementation call.
#[derive(Clone)]
pub struct Cancellation {
    receiver: watch::Receiver<Option<String>>,
}
impl Cancellation {
    pub fn reason(&self) -> Option<String> {
        self.receiver.borrow().clone()
    }
    pub async fn cancelled(&mut self) -> String {
        loop {
            if let Some(reason) = self.receiver.borrow().clone() {
                return reason;
            }
            if self.receiver.changed().await.is_err() {
                return "transport_disconnected".into();
            }
        }
    }
}

pub(super) enum Response {
    Value(Vec<u8>),
    Failure(String),
}
pub(super) struct ResponsePacket {
    response: Response,
    accepted: oneshot::Sender<Result<(), PeerError>>,
}

/// One incoming concrete call. Dropping it reports an implementation failure;
/// cancellation alone does not falsely acknowledge that application work stopped.
pub struct IncomingCall {
    pub request: Envelope,
    cancellation: Cancellation,
    response: Option<oneshot::Sender<ResponsePacket>>,
}
impl std::fmt::Debug for IncomingCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IncomingCall")
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}
impl IncomingCall {
    pub fn cancellation(&self) -> Cancellation {
        self.cancellation.clone()
    }
    /// Queues a schema-encoded result. This acknowledges queueing, not remote acceptance.
    pub async fn respond(mut self, encoded_result: Vec<u8>) -> Result<(), PeerError> {
        self.finish(Response::Value(encoded_result)).await
    }
    /// Reports an implementation/framework failure; IDL domain errors use respond.
    pub async fn fail(mut self, message: impl Into<String>) -> Result<(), PeerError> {
        self.finish(Response::Failure(message.into())).await
    }
    async fn finish(&mut self, response: Response) -> Result<(), PeerError> {
        let (accepted, receiver) = oneshot::channel();
        self.response
            .take()
            .ok_or(PeerError::Closed)?
            .send(ResponsePacket { response, accepted })
            .map_err(|_| PeerError::Closed)?;
        receiver.await.map_err(|_| PeerError::Closed)?
    }
}

/// User-facing events are bounded; cancellation is delivered directly to call signals.
#[derive(Debug)]
pub enum PeerEvent {
    Invocation(IncomingCall),
    Notification(Envelope),
}

/// A pending request with its client-side correlation ID. Dropping an Invoke wait
/// withdraws it and requests cancellation; it never replays or rolls back work.
pub struct RequestHandle {
    pub id: u64,
    receiver: oneshot::Receiver<Result<Envelope, PeerError>>,
}
impl RequestHandle {
    pub async fn wait(self) -> Result<Envelope, PeerError> {
        self.receiver.await.map_err(|_| PeerError::Closed)?
    }
}

pub(super) enum Command {
    Request {
        world: Option<u64>,
        operation: u16,
        body: Vec<u8>,
        response: oneshot::Sender<Result<Envelope, PeerError>>,
        started: oneshot::Sender<Result<u64, PeerError>>,
        permit: OwnedSemaphorePermit,
    },
    Close(oneshot::Sender<()>),
}

/// Cloneable low-level request handle. Its independent I/O driver keeps reading
/// replies, dispatch and cancellation while application futures await nested calls.
#[derive(Clone)]
pub struct Peer {
    commands: mpsc::Sender<Command>,
    slots: Arc<Semaphore>,
    protocol: Arc<Protocol>,
    session: Arc<[u8]>,
    capabilities: Arc<BTreeSet<Capability>>,
    worlds: Arc<[u64]>,
}
impl Peer {
    /// Connects a native WebSocket peer and performs the first-message handshake.
    /// TLS/deployment and generated world APIs remain host/SDK responsibilities.
    pub async fn connect(
        url: &str,
        token: &str,
        requested: &[Capability],
        mut config: PeerConfig,
    ) -> Result<(Self, mpsc::Receiver<PeerEvent>), PeerError> {
        config.validate()?;
        if !valid_token(token) {
            return Err(PeerError::Handshake);
        }
        let mut request = url
            .into_client_request()
            .map_err(|_| PeerError::Transport)?;
        if let Some(origin) = &config.origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().map_err(|_| PeerError::Protocol)?);
        }
        let websocket = WebSocketConfig::default()
            .max_message_size(Some(config.max_message_bytes))
            .max_frame_size(Some(config.max_message_bytes))
            .write_buffer_size(0)
            .max_write_buffer_size(config.max_message_bytes * 2);
        let (mut socket, _) = timeout(
            config.io_timeout,
            connect_async_with_config(request, Some(websocket), true),
        )
        .await
        .map_err(|_| PeerError::Timeout)?
        .map_err(|_| PeerError::Transport)?;
        let protocol = Protocol::new(config.max_message_bytes).map_err(|_| PeerError::Protocol)?;
        let hello = protocol
            .request(
                1,
                None,
                op::HELLO,
                &types(vec![
                    text(),
                    list(primitive("u16")),
                    list(text()),
                    list(primitive("u8")),
                ]),
                &tuple(vec![
                    Value::String(token.into()),
                    Value::List(vec![Value::U16(protocol::VERSION)]),
                    Value::List(vec![Value::String(protocol::VALUE_PROFILE.into())]),
                    Value::List(requested.iter().map(|c| Value::U8(*c as u8)).collect()),
                ]),
            )
            .map_err(|_| PeerError::Protocol)?;
        timeout(
            config.io_timeout,
            socket.send(Message::Binary(
                protocol
                    .encode(&hello)
                    .map_err(|_| PeerError::Protocol)?
                    .into(),
            )),
        )
        .await
        .map_err(|_| PeerError::Timeout)?
        .map_err(|_| PeerError::Transport)?;
        drop(hello);
        let reply = timeout(config.io_timeout, socket.next())
            .await
            .map_err(|_| PeerError::Timeout)?
            .ok_or(PeerError::Closed)?
            .map_err(|_| PeerError::Transport)?;
        let Message::Binary(raw) = reply else {
            return Err(PeerError::Handshake);
        };
        let reply = protocol.decode(&raw).map_err(|_| PeerError::Protocol)?;
        if reply.kind != Kind::Reply
            || reply.id != 1
            || reply.world.is_some()
            || reply.operation != op::HELLO
            || reply.version != protocol::VERSION
        {
            return Err(PeerError::Handshake);
        }
        let mut values = protocol::into_tuple(
            protocol
                .decode_body(
                    &types(vec![
                        bytes(),
                        list(primitive("u8")),
                        list(primitive("u64")),
                        primitive("u32"),
                        primitive("u16"),
                        text(),
                    ]),
                    &reply.body,
                )
                .map_err(|_| PeerError::Protocol)?,
        )
        .map_err(|_| PeerError::Protocol)?
        .into_iter();
        let session = protocol::bytes_value(values.next()).map_err(|_| PeerError::Protocol)?;
        if session.len() != 24 {
            return Err(PeerError::Protocol);
        }
        let capabilities = protocol::into_list(values.next().ok_or(PeerError::Protocol)?)
            .map_err(|_| PeerError::Protocol)?
            .into_iter()
            .map(|v| {
                protocol::u8_value(Some(v))
                    .ok()
                    .and_then(Capability::from_wire)
                    .ok_or(PeerError::Protocol)
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        let worlds = protocol::into_list(values.next().ok_or(PeerError::Protocol)?)
            .map_err(|_| PeerError::Protocol)?
            .into_iter()
            .map(|v| protocol::u64_value(Some(v)).map_err(|_| PeerError::Protocol))
            .collect::<Result<Vec<_>, _>>()?;
        let max_bytes = match values.next() {
            Some(Value::U32(v)) => v as usize,
            _ => return Err(PeerError::Protocol),
        };
        let max_pending =
            protocol::u16_value(values.next()).map_err(|_| PeerError::Protocol)? as usize;
        let profile = protocol::text_value(values.next()).map_err(|_| PeerError::Protocol)?;
        if max_bytes < 4096
            || max_pending == 0
            || profile != protocol::VALUE_PROFILE
            || worlds.contains(&0)
        {
            return Err(PeerError::Protocol);
        }
        config.max_message_bytes = config.max_message_bytes.min(max_bytes);
        config.max_pending = config.max_pending.min(max_pending);
        let protocol =
            Arc::new(Protocol::new(config.max_message_bytes).map_err(|_| PeerError::Protocol)?);
        let (commands, receiver) = mpsc::channel(config.max_pending);
        let (events, incoming) = mpsc::channel(config.event_queue);
        let peer = Self {
            commands,
            slots: Arc::new(Semaphore::new(config.max_pending)),
            protocol: protocol.clone(),
            session: session.into(),
            capabilities: Arc::new(capabilities),
            worlds: worlds.clone().into(),
        };
        tokio::spawn(driver::run(
            socket, receiver, events, protocol, config, worlds,
        ));
        Ok((peer, incoming))
    }
    pub fn session_id(&self) -> &[u8] {
        &self.session
    }
    pub fn capabilities(&self) -> &BTreeSet<Capability> {
        &self.capabilities
    }
    pub fn worlds(&self) -> &[u64] {
        &self.worlds
    }
    pub fn protocol(&self) -> &Protocol {
        &self.protocol
    }
    /// Capacity is fail-fast, avoiding a resource wait cycle in nested calls.
    pub async fn start_request(
        &self,
        world: Option<u64>,
        operation: u16,
        shape: &ValueType,
        value: &Value,
    ) -> Result<RequestHandle, PeerError> {
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| PeerError::Limit)?;
        let body = self
            .protocol
            .encode_body(shape, value)
            .map_err(|_| PeerError::Protocol)?;
        let (response, receiver) = oneshot::channel();
        let (started, id) = oneshot::channel();
        self.commands
            .send(Command::Request {
                world,
                operation,
                body,
                response,
                started,
                permit,
            })
            .await
            .map_err(|_| PeerError::Closed)?;
        let id = id.await.map_err(|_| PeerError::Closed)??;
        Ok(RequestHandle { id, receiver })
    }
    pub async fn request(
        &self,
        world: Option<u64>,
        operation: u16,
        shape: &ValueType,
        value: &Value,
    ) -> Result<Envelope, PeerError> {
        self.start_request(world, operation, shape, value)
            .await?
            .wait()
            .await
    }
    pub async fn start_invocation(
        &self,
        world: u64,
        invocation: &Invocation,
    ) -> Result<RequestHandle, PeerError> {
        self.start_request(
            Some(world),
            op::INVOKE,
            &protocol::invocation_type(),
            &invocation.value().map_err(|_| PeerError::Protocol)?,
        )
        .await
    }
    pub async fn invoke(&self, world: u64, invocation: &Invocation) -> Result<Envelope, PeerError> {
        self.start_invocation(world, invocation).await?.wait().await
    }
    pub async fn cancel(&self, world: u64, request_id: u64) -> Result<Envelope, PeerError> {
        self.request(
            Some(world),
            op::CANCEL_CALL,
            &types(vec![primitive("u64")]),
            &tuple(vec![Value::U64(request_id)]),
        )
        .await
    }
    pub async fn close(&self) {
        let (done, receiver) = oneshot::channel();
        if self.commands.send(Command::Close(done)).await.is_ok() {
            let _ = receiver.await;
        }
    }
}
