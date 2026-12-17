//! Low-level duplex Rust peer; generated and ergonomic world SDKs remain separate.
mod driver;
mod nats;
mod streams;
pub use streams::{StreamError, StreamReceiver, StreamScope, StreamSender};

use crate::data::Value;
use crate::schema::ValueType;
use crate::{
    Capability,
    protocol::{self, Envelope, Kind, Protocol, bytes, list, op, primitive, text, tuple, types},
    wire::Invocation,
    wire::valid_token,
};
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

type SocketSink = std::pin::Pin<Box<dyn futures_util::Sink<Message, Error = PeerError> + Send>>;
type SocketStream =
    std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<Message, PeerError>> + Send>>;

/// Local queue and wait bounds for the native duplex transport driver.
#[derive(Debug, Clone)]
pub struct PeerConfig {
    /// Offer temporary HTTP bodies during session bootstrap.
    pub http_transfers: bool,
    pub max_message_bytes: usize,
    pub max_bulk_bytes: usize,
    pub max_transfers: usize,
    pub max_pending: usize,
    pub max_incoming: usize,
    pub event_queue: usize,
    pub max_streams: usize,
    pub stream_window: u16,
    pub write_queue: usize,
    pub request_timeout: Duration,
    pub io_timeout: Duration,
    pub poll_interval: Duration,
    pub origin: Option<String>,
}
impl Default for PeerConfig {
    fn default() -> Self {
        Self {
            http_transfers: true,
            max_message_bytes: 1024 * 1024,
            max_bulk_bytes: 64 * 1024 * 1024,
            max_transfers: 8,
            max_pending: 32,
            max_incoming: 64,
            event_queue: 64,
            max_streams: 256,
            stream_window: 8,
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
            || self.max_bulk_bytes < self.max_message_bytes
            || self.max_bulk_bytes > 2 * 1024 * 1024 * 1024
            || !(1..=256).contains(&self.max_transfers)
            || [
                self.max_pending,
                self.max_incoming,
                self.event_queue,
                self.max_streams,
                self.write_queue,
            ]
            .iter()
            .any(|v| *v == 0 || *v > 4096)
            || self.stream_window == 0
            || self.stream_window > 256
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
    pub stream_scope: Option<StreamScope>,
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
    admission: Option<oneshot::Receiver<Result<StreamScope, PeerError>>>,
}
impl RequestHandle {
    /// Waits for admission of a stream-bearing invocation, before the final method result.
    pub async fn streams(&mut self) -> Result<StreamScope, PeerError> {
        self.admission
            .take()
            .ok_or(PeerError::Protocol)?
            .await
            .map_err(|_| PeerError::Closed)?
    }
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
        admission: Option<oneshot::Sender<Result<StreamScope, PeerError>>>,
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
    controls: Arc<Semaphore>,
    stream_slots: Arc<Semaphore>,
    protocol: Arc<Protocol>,
    session: Arc<[u8]>,
    capabilities: Arc<BTreeSet<Capability>>,
    worlds: Arc<[u64]>,
    streams: Arc<streams::Hub>,
    max_scopes: usize,
    lease: Option<Arc<()>>,
    weak_lease: std::sync::Weak<()>,
    bulk: Option<Arc<crate::wire::bulk::Client>>,
    bulk_threshold: usize,
}
impl Peer {
    /// Connects a native NATS peer through the runtime HTTP session endpoint.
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
        let is_nats = url.starts_with("http://");
        let websocket_socket = if is_nats {
            None
        } else {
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
            let (socket, _) = timeout(
                config.io_timeout,
                connect_async_with_config(request, Some(websocket), true),
            )
            .await
            .map_err(|_| PeerError::Timeout)?
            .map_err(|_| PeerError::Transport)?;
            Some(socket)
        };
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
                    Value::List(if config.http_transfers {
                        vec![
                            Value::String(protocol::VALUE_PROFILE.into()),
                            Value::String(protocol::BULK_PROFILE.into()),
                        ]
                    } else {
                        vec![Value::String(protocol::VALUE_PROFILE.into())]
                    }),
                    Value::List(requested.iter().map(|c| Value::U8(*c as u8)).collect()),
                ]),
            )
            .map_err(|_| PeerError::Protocol)?;
        let raw_hello = protocol.encode(&hello).map_err(|_| PeerError::Protocol)?;
        let (mut sink, mut stream): (SocketSink, SocketStream) =
            if let Some(socket) = websocket_socket {
                let (sink, stream) = socket.split();
                (
                    Box::pin(sink.sink_map_err(|_| PeerError::Transport)),
                    Box::pin(stream.map(|r| r.map_err(|_| PeerError::Transport))),
                )
            } else {
                timeout(
                    config.io_timeout,
                    nats::connect(url, raw_hello.clone(), &config),
                )
                .await
                .map_err(|_| PeerError::Timeout)??
            };
        if !is_nats {
            timeout(
                config.io_timeout,
                sink.send(Message::Binary(raw_hello.into())),
            )
            .await
            .map_err(|_| PeerError::Timeout)?
            .map_err(|_| PeerError::Transport)?;
        }
        drop(hello);
        let reply = timeout(config.io_timeout, stream.next())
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
            || ![protocol::VALUE_PROFILE, protocol::BULK_PROFILE].contains(&profile.as_str())
            || worlds.contains(&0)
        {
            return Err(PeerError::Protocol);
        }
        config.max_message_bytes = config.max_message_bytes.min(max_bytes);
        let control_pending = config.max_pending;
        config.max_pending = config.max_pending.min(max_pending);
        let bulk = if profile == protocol::BULK_PROFILE {
            Some(Arc::new(crate::wire::bulk::Client::new(
                url, &session, &config,
            )?))
        } else {
            None
        };
        let protocol = Arc::new(
            Protocol::with_body_limit(
                config.max_message_bytes,
                if bulk.is_some() {
                    config.max_bulk_bytes
                } else {
                    config.max_message_bytes
                },
            )
            .map_err(|_| PeerError::Protocol)?,
        );
        let (commands, receiver) =
            mpsc::channel(config.max_pending + control_pending + config.max_streams);
        let (events, incoming) = mpsc::channel(config.event_queue);
        let lease = Arc::new(());
        let peer = Self {
            bulk,
            bulk_threshold: config.max_message_bytes / 2,
            lease: Some(lease.clone()),
            weak_lease: Arc::downgrade(&lease),
            commands,
            streams: Arc::new(streams::Hub::new()),
            max_scopes: config.max_streams + config.max_pending + config.max_incoming,
            slots: Arc::new(Semaphore::new(config.max_pending)),
            controls: Arc::new(Semaphore::new(control_pending)),
            stream_slots: Arc::new(Semaphore::new(config.max_streams)),
            protocol: protocol.clone(),
            session: session.into(),
            capabilities: Arc::new(capabilities),
            worlds: worlds.clone().into(),
        };
        let mut driver_peer = peer.clone();
        driver_peer.lease = None;
        tokio::spawn(driver::run(
            (sink, stream),
            receiver,
            events,
            protocol,
            config,
            worlds,
            driver_peer,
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
        let slots = match operation {
            op::INVOKE => &self.slots,
            op::STREAM_CREDIT
            | op::STREAM_ITEM
            | op::STREAM_END
            | op::STREAM_FINISH
            | op::STREAM_CANCEL => &self.stream_slots,
            _ => &self.controls,
        };
        let permit = slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| PeerError::Limit)?;
        let mut body = self
            .protocol
            .encode_body(shape, value)
            .map_err(|_| PeerError::Protocol)?;
        let mut operation = operation;
        let mut withdrawal = None;
        if operation == op::INVOKE && body.len() > self.bulk_threshold {
            let envelope = self
                .bulk
                .as_ref()
                .ok_or(PeerError::Limit)?
                .upload(Envelope {
                    version: protocol::VERSION,
                    kind: Kind::Request,
                    id: 1,
                    world,
                    operation,
                    body,
                })
                .await?;
            withdrawal = Some(crate::wire::bulk::Withdrawal::new(
                self.bulk.clone().ok_or(PeerError::Limit)?,
                &envelope,
            )?);
            body = envelope.body;
            operation = envelope.operation;
        }
        let (admission_tx, admission_rx) = oneshot::channel();
        let admission = (operation & !protocol::BULK_BIT == op::INVOKE).then_some(admission_rx);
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
                admission: (operation & !protocol::BULK_BIT == op::INVOKE).then_some(admission_tx),
            })
            .await
            .map_err(|_| PeerError::Closed)?;
        let id = id.await.map_err(|_| PeerError::Closed)??;
        if let Some(withdrawal) = &mut withdrawal {
            withdrawal.disarm();
        }
        Ok(RequestHandle {
            id,
            receiver,
            admission,
        })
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
