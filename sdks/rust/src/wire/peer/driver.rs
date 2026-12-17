use super::*;
use crate::wire::task::AbortOnDrop;
use futures_util::{future::BoxFuture, stream::FuturesUnordered};
use std::{collections::BTreeMap, time::Instant};

struct Pending {
    world: Option<u64>,
    operation: u16,
    deadline: Instant,
    response: oneshot::Sender<Result<Envelope, PeerError>>,
    admission: Option<oneshot::Sender<Result<StreamScope, PeerError>>>,
    stream_key: Option<crate::wire::Key>,
    _permit: OwnedSemaphorePermit,
}
type Completion = (Envelope, Result<ResponsePacket, oneshot::error::RecvError>);
enum Deferred {
    Request(Command),
    Automatic(Option<u64>, u16, ValueType, Value),
}
enum Write {
    Close(oneshot::Sender<()>),
    Envelope(Envelope),
    Message(Message),
    Cancel(u64),
}
struct Driver {
    deferred: std::collections::VecDeque<Deferred>,
    peer: Peer,
    automatic: std::collections::BTreeSet<u64>,
    protocol: Arc<Protocol>,
    config: PeerConfig,
    worlds: Vec<u64>,
    writer: mpsc::Sender<Write>,
    bulk_dispatch: std::collections::BTreeSet<u64>,
    bulk_cancelled: BTreeMap<u64, String>,
    events: mpsc::Sender<PeerEvent>,
    pending: BTreeMap<u64, Pending>,
    incoming: BTreeMap<u64, (Option<u64>, watch::Sender<Option<String>>)>,
    responses: FuturesUnordered<BoxFuture<'static, Completion>>,
    next: u64,
    last_dispatch: u64,
}
impl Driver {
    fn downloaded(
        &mut self,
        header: Envelope,
        result: Result<Envelope, PeerError>,
    ) -> Result<(), PeerError> {
        match result {
            Ok(envelope) => self.receive(envelope),
            Err(error) => {
                if header.kind == Kind::Request {
                    self.bulk_dispatch.remove(&header.id);
                    self.bulk_cancelled.remove(&header.id);
                    let reply = self
                        .protocol
                        .error(
                            &header,
                            protocol::ProtocolError::new(
                                "transfer_failed",
                                "temporary body download failed",
                            ),
                        )
                        .map_err(|_| PeerError::Protocol)?;
                    self.send(reply)?;
                } else if let Some(pending) = self.pending.remove(&header.id) {
                    let _ = pending.response.send(Err(error));
                }
                Ok(())
            }
        }
    }
    fn send(&self, envelope: Envelope) -> Result<(), PeerError> {
        self.writer
            .try_send(Write::Envelope(envelope))
            .map_err(|_| PeerError::Limit)
    }
    fn id(&mut self) -> Result<u64, PeerError> {
        self.next = self.next.checked_add(1).ok_or(PeerError::Limit)?;
        Ok(self.next)
    }
    fn request(&mut self, command: Command) -> Result<Option<oneshot::Sender<()>>, PeerError> {
        let streaming = matches!(&command, Command::Request { operation, .. } if matches!(*operation,
            op::STREAM_CREDIT | op::STREAM_ITEM | op::STREAM_END | op::STREAM_FINISH | op::STREAM_CANCEL));
        let reserve = usize::from(self.writer.max_capacity() > 1);
        if self.writer.capacity() == 0 || (streaming && self.writer.capacity() <= reserve) {
            if self.deferred.len()
                >= self
                    .config
                    .max_streams
                    .saturating_mul(usize::from(self.config.stream_window) + 3)
            {
                return Err(PeerError::Limit);
            }
            self.deferred.push_back(Deferred::Request(command));
            return Ok(None);
        }
        let (world, operation, body, response, started, permit, admission) = match command {
            Command::Request {
                world,
                operation,
                body,
                response,
                started,
                permit,
                admission,
            } => (world, operation, body, response, started, permit, admission),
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
        let stream_key = if matches!(
            operation,
            op::STREAM_ITEM | op::STREAM_CREDIT | op::STREAM_END | op::STREAM_FINISH
        ) {
            let shape = match operation {
                op::STREAM_ITEM => protocol::stream_item_type(),
                op::STREAM_CREDIT => protocol::stream_credit_type(),
                op::STREAM_END => protocol::stream_end_type(),
                _ => types(vec![protocol::stream_key_type()]),
            };
            protocol::into_tuple(
                self.protocol
                    .decode_body(&shape, &envelope.body)
                    .map_err(|_| PeerError::Protocol)?,
            )
            .map_err(|_| PeerError::Protocol)?
            .into_iter()
            .next()
            .and_then(|v| crate::wire::Key::decode(v).ok())
        } else {
            None
        };
        if let Err(error) = self.send(envelope) {
            let _ = started.send(Err(error.clone()));
            let _ = response.send(Err(error.clone()));
            return Err(error);
        }
        self.pending.insert(
            id,
            Pending {
                world,
                operation: operation & !protocol::BULK_BIT,
                admission,
                stream_key,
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
                if self.automatic.remove(&envelope.id) {
                    if envelope.kind == Kind::Error {
                        let fields = protocol::into_tuple(
                            self.protocol
                                .decode_body(&types(vec![text(), text()]), &envelope.body)
                                .map_err(|_| PeerError::Protocol)?,
                        )
                        .map_err(|_| PeerError::Protocol)?;
                        let code = protocol::text_value(fields.into_iter().next())
                            .map_err(|_| PeerError::Protocol)?;
                        if code != "stream_ended" {
                            return Err(PeerError::Protocol);
                        }
                    }
                    return Ok(());
                }
                if let Some(pending) = self.pending.remove(&envelope.id) {
                    if let Some(admission) = pending.admission {
                        let _ = admission.send(Err(PeerError::Protocol));
                    }
                    if pending.world != envelope.world || pending.operation != envelope.operation {
                        return Err(PeerError::Protocol);
                    }
                    let _ = pending.response.send(Ok(envelope));
                }
            }
            Kind::Request => {
                let bulk_reserved = self.bulk_dispatch.remove(&envelope.id);
                if envelope.operation != op::DISPATCH
                    || (!bulk_reserved && envelope.id <= self.last_dispatch)
                    || !envelope.world.is_some_and(|w| self.worlds.contains(&w))
                    || self.incoming.len() >= self.config.max_incoming
                {
                    return Err(PeerError::Protocol);
                }
                self.last_dispatch = self.last_dispatch.max(envelope.id);
                if let Some(reason) = self.bulk_cancelled.remove(&envelope.id) {
                    let mut ack = self
                        .protocol
                        .error(&envelope, protocol::ProtocolError::new("cancelled", reason))
                        .map_err(|_| PeerError::Protocol)?;
                    ack.operation = op::DISPATCH;
                    self.send(ack)?;
                    return Ok(());
                }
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
                        stream_scope: if self.peer.streams.has_scope(envelope.world, envelope.id, 1)
                        {
                            Some(self.peer.streams.scope(
                                self.peer.clone(),
                                envelope.world.ok_or(PeerError::Protocol)?,
                                envelope.id,
                                1,
                            )?)
                        } else {
                            None
                        },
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
                if envelope.operation == op::STREAM_SCOPE {
                    let mut v = protocol::into_tuple(
                        self.protocol
                            .decode_body(&protocol::stream_scope_type(), &envelope.body)
                            .map_err(|_| PeerError::Protocol)?,
                    )
                    .map_err(|_| PeerError::Protocol)?
                    .into_iter();
                    let request = protocol::u64_value(v.next()).map_err(|_| PeerError::Protocol)?;
                    let call = protocol::u64_value(v.next()).map_err(|_| PeerError::Protocol)?;
                    let role = protocol::u8_value(v.next()).map_err(|_| PeerError::Protocol)?;
                    let scope = self.peer.streams.scope(
                        self.peer.clone(),
                        envelope.world.ok_or(PeerError::Protocol)?,
                        call,
                        role,
                    )?;
                    if role == 0 {
                        if let Some(pending) = self.pending.get_mut(&request) {
                            if let Some(admission) = pending.admission.take() {
                                let _ = admission.send(Ok(scope));
                            }
                        }
                    }
                    return Ok(());
                }
                if envelope.operation == op::STREAM_SCOPE_END {
                    let mut v = protocol::into_tuple(
                        self.protocol
                            .decode_body(&protocol::stream_scope_end_type(), &envelope.body)
                            .map_err(|_| PeerError::Protocol)?,
                    )
                    .map_err(|_| PeerError::Protocol)?
                    .into_iter();
                    let call = protocol::u64_value(v.next()).map_err(|_| PeerError::Protocol)?;
                    let role = protocol::u8_value(v.next()).map_err(|_| PeerError::Protocol)?;
                    let reason = protocol::text_value(v.next()).map_err(|_| PeerError::Protocol)?;
                    self.peer.streams.end(
                        envelope.world.ok_or(PeerError::Protocol)?,
                        call,
                        role,
                        reason,
                    )?;
                    return Ok(());
                }
                if matches!(
                    envelope.operation,
                    op::STREAM_OPEN | op::STREAM_CREDITED | op::STREAM_DATA | op::STREAM_EOF
                ) {
                    if let Some((operation, value)) =
                        self.peer
                            .streams
                            .receive(&envelope, &self.protocol, &self.config)?
                    {
                        self.automatic_request(
                            envelope.world,
                            operation,
                            protocol::stream_credit_type(),
                            value,
                        )?;
                    }
                    return Ok(());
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
                    if self.bulk_dispatch.contains(&id) {
                        self.bulk_cancelled.insert(id, reason.clone());
                    }
                    if let Some((world, signal)) = self.incoming.get(&id) {
                        if *world != envelope.world {
                            return Err(PeerError::Protocol);
                        }
                        signal.send_replace(Some(reason));
                    } else if id <= self.last_dispatch
                        && envelope.world.is_some_and(|w| self.worlds.contains(&w))
                    {
                        let ack = Envelope {
                            version: protocol::VERSION,
                            kind: Kind::Error,
                            id,
                            world: envelope.world,
                            operation: op::DISPATCH,
                            body: self
                                .protocol
                                .encode_body(
                                    &types(vec![text(), text()]),
                                    &tuple(vec![
                                        Value::String("cancelled".into()),
                                        Value::String(reason),
                                    ]),
                                )
                                .map_err(|_| PeerError::Protocol)?,
                        };
                        self.send(ack)?;
                    }
                    self.writer
                        .try_send(Write::Cancel(id))
                        .map_err(|_| PeerError::Limit)?;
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
            self.send(header)
        })();
        if let Some(accepted) = accepted {
            let _ = accepted.send(result.clone());
        }
        result
    }
    fn automatic_request(
        &mut self,
        world: Option<u64>,
        operation: u16,
        shape: ValueType,
        value: Value,
    ) -> Result<(), PeerError> {
        if self.writer.capacity() <= usize::from(self.writer.max_capacity() > 1) {
            if self.deferred.len()
                >= self
                    .config
                    .max_streams
                    .saturating_mul(usize::from(self.config.stream_window) + 3)
            {
                return Err(PeerError::Limit);
            }
            self.deferred
                .push_back(Deferred::Automatic(world, operation, shape, value));
            return Ok(());
        }
        if self.automatic.len()
            >= self
                .config
                .max_streams
                .saturating_mul(usize::from(self.config.stream_window) + 2)
        {
            return Err(PeerError::Limit);
        }
        let id = self.id()?;
        let request = self
            .protocol
            .request(id, world, operation, &shape, &value)
            .map_err(|_| PeerError::Protocol)?;
        self.send(request)?;
        self.automatic.insert(id);
        Ok(())
    }
    fn maintain(&mut self) -> Result<(), PeerError> {
        if self.peer.weak_lease.strong_count() == 0 {
            return Err(PeerError::Closed);
        }
        for (world, key, operation, count) in self.peer.streams.controls() {
            let (shape, value) = if operation == op::STREAM_CREDIT {
                (
                    protocol::stream_credit_type(),
                    tuple(vec![key.value(), Value::U64(count)]),
                )
            } else {
                (
                    types(vec![protocol::stream_key_type()]),
                    tuple(vec![key.value()]),
                )
            };
            self.automatic_request(Some(world), operation, shape, value)?;
        }
        for (world, key) in self.peer.streams.withdrawals() {
            self.automatic_request(
                Some(world),
                op::STREAM_CANCEL,
                types(vec![protocol::stream_key_type()]),
                tuple(vec![key.value()]),
            )?;
        }
        while self.writer.capacity() > usize::from(self.writer.max_capacity() > 1) {
            match self.deferred.pop_front() {
                Some(Deferred::Request(command)) => {
                    self.request(command)?;
                }
                Some(Deferred::Automatic(world, operation, shape, value)) => {
                    self.automatic_request(world, operation, shape, value)?
                }
                None => break,
            }
        }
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
                if let Some(key) = pending.stream_key {
                    self.automatic_request(
                        pending.world,
                        op::STREAM_CANCEL,
                        types(vec![protocol::stream_key_type()]),
                        tuple(vec![key.value()]),
                    )?;
                }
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
                    self.send(cancel)?;
                }
            }
        }
        Ok(())
    }
}

pub(super) async fn run(
    socket: (SocketSink, SocketStream),
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<PeerEvent>,
    protocol: Arc<Protocol>,
    config: PeerConfig,
    worlds: Vec<u64>,
    peer: Peer,
) {
    let (mut sink, mut stream) = socket;
    let (writer, mut writes) = mpsc::channel::<Write>(config.write_queue);
    let (finished, mut finish) = watch::channel(false);
    let io_timeout = config.io_timeout;
    let writer_protocol = protocol.clone();
    let bulk = peer.bulk.clone();
    let threshold = peer.bulk_threshold;
    let max_transfers = config.max_transfers;
    let _writer = AbortOnDrop(tokio::spawn(async move {
        let mut uploads = FuturesUnordered::<
            BoxFuture<'static, (u64, Result<Option<Envelope>, PeerError>)>,
        >::new();
        let mut cancellations = BTreeMap::new();
        loop {
            let mut withdrawal = None;
            let message = tokio::select! {
                write = writes.recv() => match write {
                    Some(Write::Close(done)) => {
                        let _ = timeout(io_timeout, sink.send(Message::Close(None))).await;
                        let _ = done.send(());
                        break;
                    }
                    Some(Write::Cancel(id)) => {
                        if let Some(cancel) = cancellations.remove(&id) { futures_util::future::AbortHandle::abort(&cancel); }
                        continue;
                    }
                    Some(Write::Message(message)) => message,
                    Some(Write::Envelope(envelope)) => {
                        if crate::wire::bulk::external(&envelope, threshold) {
                            let Some(client) = bulk.clone() else { break; };
                            if uploads.len() >= max_transfers { break; }
                            let id = envelope.id;
                            let (handle, registration) = futures_util::future::AbortHandle::new_pair();
                            cancellations.insert(id, handle);
                            uploads.push(Box::pin(async move {
                                (id, match futures_util::future::Abortable::new(client.upload(envelope), registration).await { Ok(result) => result.map(Some), Err(_) => Ok(None) })
                            }));
                            continue;
                        }
                        match writer_protocol.encode(&envelope) { Ok(raw) => Message::Binary(raw.into()), Err(_) => break }
                    }
                    None => break,
                },
                Some((id, result)) = uploads.next(), if !uploads.is_empty() => {
                    cancellations.remove(&id);
                    match result {
                        Ok(Some(envelope)) => {
                            if let Some(client) = bulk.clone() { withdrawal = crate::wire::bulk::Withdrawal::new(client, &envelope).ok(); }
                            match writer_protocol.encode(&envelope) { Ok(raw) => Message::Binary(raw.into()), Err(_) => break }
                        }
                        Ok(None) => continue,
                        Err(_) => break,
                    }
                }
            };
            if !matches!(timeout(io_timeout, sink.send(message)).await, Ok(Ok(()))) {
                break;
            }
            if let Some(withdrawal) = &mut withdrawal {
                withdrawal.disarm();
            }
        }
        let _ = finished.send(true);
    }));
    let mut tick = tokio::time::interval(config.poll_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut driver = Driver {
        bulk_dispatch: std::collections::BTreeSet::new(),
        bulk_cancelled: BTreeMap::new(),
        deferred: std::collections::VecDeque::new(),
        peer,
        automatic: std::collections::BTreeSet::new(),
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
    let mut downloads =
        FuturesUnordered::<BoxFuture<'static, (Envelope, Result<Envelope, PeerError>)>>::new();
    loop {
        let result = tokio::select! {
            command = commands.recv() => match command {
                Some(command) => match driver.request(command) { Ok(Some(done)) => { close = Some(done); break; }, Ok(None) => Ok(()), Err(e) => Err(e) },
                None => break,
            },
            message = stream.next() => match message {
                Some(Ok(Message::Binary(raw))) => {
                    match driver.protocol.decode(&raw).map_err(|_| PeerError::Protocol) {
                        Ok(envelope) if envelope.operation & protocol::BULK_BIT != 0 => {
                            if downloads.len() >= driver.config.max_transfers { break; }
                            let Some(client) = driver.peer.bulk.clone() else { break; };
                            if envelope.kind == Kind::Request {
                                if envelope.operation != op::DISPATCH | protocol::BULK_BIT || envelope.id <= driver.last_dispatch { break; }
                                driver.last_dispatch = envelope.id;
                                driver.bulk_dispatch.insert(envelope.id);
                            }
                            let mut header = envelope.clone();
                            header.body.clear();
                            header.operation &= !protocol::BULK_BIT;
                            downloads.push(Box::pin(async move { (header, client.download(envelope).await) }));
                            Ok(())
                        }
                        Ok(envelope) => driver.receive(envelope),
                        Err(error) => Err(error),
                    }
                },
                Some(Ok(Message::Ping(data))) => driver.writer.try_send(Write::Message(Message::Pong(data))).map_err(|_| PeerError::Limit),
                Some(Ok(Message::Pong(_))) => Ok(()),
                _ => break,
            },
            Some(response) = driver.responses.next(), if !driver.responses.is_empty() => driver.complete(response),
            Some((header, result)) = downloads.next(), if !downloads.is_empty() => driver.downloaded(header, result),
            _ = tick.tick() => driver.maintain(),
            _ = finish.changed() => break,
        };
        if result.is_err() {
            break;
        }
    }
    driver.peer.streams.close();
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
    let (closed, closing) = oneshot::channel();
    if driver.writer.try_send(Write::Close(closed)).is_ok() {
        let _ = timeout(driver.config.io_timeout, closing).await;
    }
    drop(_writer);
    if let Some(done) = close {
        let _ = done.send(());
    }
}
