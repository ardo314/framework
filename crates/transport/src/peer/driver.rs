use super::*;
use crate::task::AbortOnDrop;
use futures_util::{future::BoxFuture, stream::FuturesUnordered};
use std::{collections::BTreeMap, time::Instant};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

struct Pending {
    world: Option<u64>,
    operation: u16,
    deadline: Instant,
    response: oneshot::Sender<Result<Envelope, PeerError>>,
    _permit: OwnedSemaphorePermit,
}
type Completion = (Envelope, Result<ResponsePacket, oneshot::error::RecvError>);
struct Driver {
    protocol: Arc<Protocol>,
    config: PeerConfig,
    worlds: Vec<u64>,
    writer: mpsc::Sender<Message>,
    events: mpsc::Sender<PeerEvent>,
    pending: BTreeMap<u64, Pending>,
    incoming: BTreeMap<u64, (Option<u64>, watch::Sender<Option<String>>)>,
    responses: FuturesUnordered<BoxFuture<'static, Completion>>,
    next: u64,
    last_dispatch: u64,
}
impl Driver {
    fn send(&self, envelope: &Envelope) -> Result<(), PeerError> {
        let bytes = self
            .protocol
            .encode(envelope)
            .map_err(|_| PeerError::Protocol)?;
        self.writer
            .try_send(Message::Binary(bytes.into()))
            .map_err(|_| PeerError::Limit)
    }
    fn id(&mut self) -> Result<u64, PeerError> {
        self.next = self.next.checked_add(1).ok_or(PeerError::Limit)?;
        Ok(self.next)
    }
    fn request(&mut self, command: Command) -> Result<Option<oneshot::Sender<()>>, PeerError> {
        let (world, operation, body, response, started, permit) = match command {
            Command::Request {
                world,
                operation,
                body,
                response,
                started,
                permit,
            } => (world, operation, body, response, started, permit),
            Command::Close(done) => return Ok(Some(done)),
        };
        if response.is_closed() {
            return Ok(None);
        }
        let id = self.id()?;
        let envelope = Envelope {
            version: protocol::VERSION,
            kind: Kind::Request,
            id,
            world,
            operation,
            body,
        };
        if let Err(error) = self.send(&envelope) {
            let _ = started.send(Err(error.clone()));
            let _ = response.send(Err(error.clone()));
            return Err(error);
        }
        self.pending.insert(
            id,
            Pending {
                world,
                operation,
                deadline: Instant::now() + self.config.request_timeout,
                response,
                _permit: permit,
            },
        );
        let _ = started.send(Ok(id));
        Ok(None)
    }
    fn receive(&mut self, envelope: Envelope) -> Result<(), PeerError> {
        if envelope.version != protocol::VERSION {
            return Err(PeerError::Protocol);
        }
        match envelope.kind {
            Kind::Reply | Kind::Error => {
                if envelope.id == 0 || envelope.id > self.next {
                    return Err(PeerError::Protocol);
                }
                if let Some(pending) = self.pending.remove(&envelope.id) {
                    if pending.world != envelope.world || pending.operation != envelope.operation {
                        return Err(PeerError::Protocol);
                    }
                    let _ = pending.response.send(Ok(envelope));
                }
            }
            Kind::Request => {
                if envelope.operation != op::DISPATCH
                    || envelope.id <= self.last_dispatch
                    || !envelope.world.is_some_and(|w| self.worlds.contains(&w))
                    || self.incoming.len() >= self.config.max_incoming
                {
                    return Err(PeerError::Protocol);
                }
                self.last_dispatch = envelope.id;
                // Validate the dispatch wrapper before exposing it to application code.
                Invocation::decode(&self.protocol, &envelope).map_err(|_| PeerError::Protocol)?;
                let (cancel, receiver) = watch::channel(None);
                let (response, completion) = oneshot::channel();
                self.incoming.insert(envelope.id, (envelope.world, cancel));
                let header = Envelope {
                    version: envelope.version,
                    kind: envelope.kind,
                    id: envelope.id,
                    world: envelope.world,
                    operation: envelope.operation,
                    body: Vec::new(),
                };
                self.responses
                    .push(Box::pin(async move { (header, completion.await) }));
                self.events
                    .try_send(PeerEvent::Invocation(IncomingCall {
                        request: envelope,
                        cancellation: Cancellation { receiver },
                        response: Some(response),
                    }))
                    .map_err(|_| PeerError::Limit)?;
            }
            Kind::Notification => {
                if envelope.id != 0 {
                    return Err(PeerError::Protocol);
                }
                if envelope.operation == op::CANCEL_DISPATCH {
                    let mut values = protocol::into_tuple(
                        self.protocol
                            .decode_body(&types(vec![primitive("u64"), text()]), &envelope.body)
                            .map_err(|_| PeerError::Protocol)?,
                    )
                    .map_err(|_| PeerError::Protocol)?
                    .into_iter();
                    let id = protocol::u64_value(values.next()).map_err(|_| PeerError::Protocol)?;
                    let reason =
                        protocol::text_value(values.next()).map_err(|_| PeerError::Protocol)?;
                    if let Some((world, signal)) = self.incoming.get(&id) {
                        if *world != envelope.world {
                            return Err(PeerError::Protocol);
                        }
                        signal.send_replace(Some(reason));
                    }
                } else {
                    self.events
                        .try_send(PeerEvent::Notification(envelope))
                        .map_err(|_| PeerError::Limit)?;
                }
            }
        }
        Ok(())
    }
    fn complete(&mut self, (mut header, packet): Completion) -> Result<(), PeerError> {
        self.incoming.remove(&header.id);
        let (response, accepted) = match packet {
            Ok(packet) => (packet.response, Some(packet.accepted)),
            Err(_) => (
                Response::Failure("implementation handler dropped".into()),
                None,
            ),
        };
        let result = (|| {
            match response {
                Response::Value(value) => {
                    header.kind = Kind::Reply;
                    header.body = self
                        .protocol
                        .encode_body(&types(vec![bytes()]), &tuple(vec![Value::Bytes(value)]))
                        .map_err(|_| PeerError::Protocol)?;
                }
                Response::Failure(message) => {
                    header.kind = Kind::Error;
                    let message: String = message.chars().take(256).collect();
                    header.body = self
                        .protocol
                        .encode_body(
                            &types(vec![text(), text()]),
                            &tuple(vec![
                                Value::String("implementation_error".into()),
                                Value::String(message),
                            ]),
                        )
                        .map_err(|_| PeerError::Protocol)?;
                }
            }
            self.send(&header)
        })();
        if let Some(accepted) = accepted {
            let _ = accepted.send(result.clone());
        }
        result
    }
    fn maintain(&mut self) -> Result<(), PeerError> {
        let now = Instant::now();
        let retired: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.response.is_closed() || p.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in retired {
            if let Some(pending) = self.pending.remove(&id) {
                let _ = pending.response.send(Err(PeerError::Timeout));
                if pending.operation == op::INVOKE {
                    let cancel_id = self.id()?;
                    let cancel = self
                        .protocol
                        .request(
                            cancel_id,
                            pending.world,
                            op::CANCEL_CALL,
                            &types(vec![primitive("u64")]),
                            &tuple(vec![Value::U64(id)]),
                        )
                        .map_err(|_| PeerError::Protocol)?;
                    self.send(&cancel)?;
                }
            }
        }
        Ok(())
    }
}

pub(super) async fn run(
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<PeerEvent>,
    protocol: Arc<Protocol>,
    config: PeerConfig,
    worlds: Vec<u64>,
) {
    let (mut sink, mut stream) = socket.split();
    let (writer, mut writes) = mpsc::channel::<Message>(config.write_queue);
    let (finished, mut finish) = watch::channel(false);
    let io_timeout = config.io_timeout;
    let _writer = AbortOnDrop(tokio::spawn(async move {
        while let Some(message) = writes.recv().await {
            if !matches!(timeout(io_timeout, sink.send(message)).await, Ok(Ok(()))) {
                break;
            }
        }
        let _ = finished.send(true);
    }));
    let mut tick = tokio::time::interval(config.poll_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut driver = Driver {
        protocol,
        config,
        worlds,
        writer,
        events,
        pending: BTreeMap::new(),
        incoming: BTreeMap::new(),
        responses: FuturesUnordered::new(),
        next: 1,
        last_dispatch: 0,
    };
    let mut close = None;
    loop {
        let result = tokio::select! {
            command = commands.recv() => match command {
                Some(command) => match driver.request(command) { Ok(Some(done)) => { close = Some(done); break; }, Ok(None) => Ok(()), Err(e) => Err(e) },
                None => break,
            },
            message = stream.next() => match message {
                Some(Ok(Message::Binary(raw))) => driver.protocol.decode(&raw).map_err(|_| PeerError::Protocol).and_then(|e| driver.receive(e)),
                Some(Ok(Message::Ping(data))) => driver.writer.try_send(Message::Pong(data)).map_err(|_| PeerError::Limit),
                Some(Ok(Message::Pong(_))) => Ok(()),
                _ => break,
            },
            Some(response) = driver.responses.next(), if !driver.responses.is_empty() => driver.complete(response),
            _ = tick.tick() => driver.maintain(),
            _ = finish.changed() => break,
        };
        if result.is_err() {
            break;
        }
    }
    for (_, pending) in driver.pending {
        let _ = pending.response.send(Err(PeerError::Closed));
    }
    for (_, (_, cancellation)) in driver.incoming {
        cancellation.send_replace(Some("transport_disconnected".into()));
    }
    // Drop queued commands and completion senders before acknowledging local close.
    commands.close();
    while commands.try_recv().is_ok() {}
    drop(driver.responses);
    drop(_writer);
    if let Some(done) = close {
        let _ = done.send(());
    }
}
