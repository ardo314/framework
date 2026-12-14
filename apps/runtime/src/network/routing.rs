use crate::network::{
    Capability, MethodSchema, ServerConfig,
    operations::{check_fingerprint, core},
    protocol::{
        self, Envelope, Kind, Protocol, ProtocolError, bytes, op, primitive, text, tuple, types,
    },
    state::Host,
};
use crate::{EncodingLimits, EntityId, ExecutionDirective, ExecutionPermit, Value};
use framework_schema::DeclarationKind;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

/// A concrete call target and encoded schema parameter tuple, not a provider selector.
#[derive(Debug, Clone)]
pub struct Invocation {
    /// Behaviour 0 or service 1. Systems are plugin-scheduled, not invoked.
    pub target: u8,
    pub entity: Option<u64>,
    pub concrete: String,
    pub fingerprint: String,
    pub method: String,
    pub arguments: Vec<u8>,
    pub timeout: Duration,
}
impl Invocation {
    /// Encodes metadata independently of the schema-defined argument bytes.
    #[cfg(test)]
    pub fn value(&self) -> Result<Value, ProtocolError> {
        let milliseconds = u32::try_from(self.timeout.as_millis())
            .map_err(|_| ProtocolError::new("bad_deadline", "deadline exceeds wire range"))?;
        Ok(tuple(vec![
            Value::U8(self.target),
            protocol::optional(self.entity.map(Value::U64)),
            Value::String(self.concrete.clone()),
            Value::String(self.fingerprint.clone()),
            Value::String(self.method.clone()),
            Value::Bytes(self.arguments.clone()),
            Value::U32(milliseconds),
        ]))
    }
    /// Reads validated metadata from an Invoke or Dispatch envelope.
    pub fn decode(protocol: &Protocol, envelope: &Envelope) -> Result<Self, ProtocolError> {
        let mut values = protocol::into_tuple(
            protocol.decode_body(&protocol::invocation_type(), &envelope.body)?,
        )?
        .into_iter();
        let target = protocol::u8_value(values.next())?;
        let entity = match values.next() {
            Some(Value::Option(value)) => {
                value.map(|v| protocol::u64_value(Some(*v))).transpose()?
            }
            _ => return Err(ProtocolError::malformed()),
        };
        let concrete = protocol::text_value(values.next())?;
        let fingerprint = protocol::text_value(values.next())?;
        let method = protocol::text_value(values.next())?;
        let arguments = protocol::bytes_value(values.next())?;
        let milliseconds = match values.next() {
            Some(Value::U32(v)) => v,
            _ => return Err(ProtocolError::malformed()),
        };
        Ok(Self {
            target,
            entity,
            concrete,
            fingerprint,
            method,
            arguments,
            timeout: Duration::from_millis(u64::from(milliseconds)),
        })
    }
}

pub(crate) struct Delivery {
    pub session: Vec<u8>,
    pub envelope: Result<Envelope, ProtocolError>,
}
pub(crate) struct Call {
    pub(crate) caller: Vec<u8>,
    pub(crate) callee: Vec<u8>,
    pub(crate) request: Envelope,
    pub(crate) permit: ExecutionPermit,
    concrete: String,
    method: String,
    pub(crate) deadline: Instant,
    pub(crate) cancelled: Option<Instant>,
    pub(crate) cancel_code: Option<&'static str>,
    pub(crate) response_sent: bool,
    streaming: bool,
}
pub(crate) struct CallSet {
    protocol: Arc<Protocol>,
    pub(crate) entries: BTreeMap<u64, Call>,
    next: u64,
    max: usize,
    per_caller: usize,
    per_callee: usize,
    grace: Duration,
}
impl CallSet {
    pub fn new(config: &ServerConfig, protocol: Arc<Protocol>) -> Self {
        Self {
            protocol,
            entries: BTreeMap::new(),
            next: 0,
            max: config.max_calls,
            per_caller: config.calls_per_caller,
            per_callee: config.calls_per_callee,
            grace: config.cancellation_grace,
        }
    }
    fn capacity(&self, caller: &[u8], callee: &[u8]) -> Result<(), ProtocolError> {
        if self.entries.len() >= self.max
            || self
                .entries
                .values()
                .filter(|c| c.caller == caller && c.cancelled.is_none())
                .count()
                >= self.per_caller
            || self.entries.values().filter(|c| c.callee == callee).count() >= self.per_callee
        {
            return Err(ProtocolError::new(
                "call_limit",
                "invocation capacity exhausted",
            ));
        }
        Ok(())
    }
    fn failure(&self, call: &Call, code: &'static str) -> Delivery {
        Delivery {
            session: call.caller.clone(),
            envelope: self.protocol.error(
                &call.request,
                ProtocolError::new(code, format!("invocation ended: {code}")),
            ),
        }
    }
    pub(crate) fn cancel(
        &mut self,
        id: u64,
        code: &'static str,
        now: Instant,
    ) -> (bool, Vec<Delivery>) {
        let Some(call) = self.entries.get_mut(&id) else {
            return (false, vec![]);
        };
        if call.cancelled.is_some() {
            return (false, vec![]);
        }
        call.cancelled = Some(now.checked_add(self.grace).unwrap_or(now));
        call.cancel_code = Some(code);
        let cancellation = self
            .protocol
            .encode_body(
                &types(vec![primitive("u64"), text()]),
                &tuple(vec![Value::U64(id), Value::String(code.into())]),
            )
            .map(|body| Envelope {
                version: protocol::VERSION,
                kind: Kind::Notification,
                id: 0,
                world: call.request.world,
                operation: op::CANCEL_DISPATCH,
                body,
            });
        let delivery = Delivery {
            session: call.callee.clone(),
            envelope: cancellation,
        };
        let failure = Delivery {
            session: call.caller.clone(),
            envelope: self.protocol.error(
                &call.request,
                ProtocolError::new(code, format!("invocation ended: {code}")),
            ),
        };
        (
            true,
            if call.response_sent {
                vec![delivery]
            } else {
                vec![failure, delivery]
            },
        )
    }
    pub fn disconnected(&mut self, session: &[u8], now: Instant) -> Vec<Delivery> {
        let ids: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, c)| c.caller == session || c.callee == session)
            .map(|(id, _)| *id)
            .collect();
        let mut deliveries = Vec::new();
        for id in ids {
            if self.entries.get(&id).is_some_and(|c| c.callee == session) {
                if let Some(call) = self.entries.remove(&id) {
                    if call.caller != session && call.cancelled.is_none() && !call.response_sent {
                        deliveries.push(self.failure(&call, "callee_disconnected"));
                    }
                }
            } else {
                deliveries.extend(self.cancel(id, "caller_disconnected", now).1);
            }
        }
        deliveries
    }
    pub fn maintain(
        &mut self,
        now: Instant,
        mut directive: impl FnMut(u64, &ExecutionPermit) -> Option<ExecutionDirective>,
    ) -> (Vec<Delivery>, BTreeSet<Vec<u8>>) {
        let mut cancellations = Vec::new();
        let mut failed = BTreeSet::new();
        for (id, call) in &self.entries {
            if let Some(retire_at) = call.cancelled {
                if now >= retire_at {
                    failed.insert(call.callee.clone());
                }
            } else if now >= call.deadline {
                cancellations.push((*id, "deadline_exceeded"));
            } else {
                match call
                    .request
                    .world
                    .and_then(|world| directive(world, &call.permit))
                {
                    Some(ExecutionDirective::Continue) => {}
                    Some(ExecutionDirective::CancelRequested) => {
                        cancellations.push((*id, "world_stopped"))
                    }
                    _ => {
                        failed.insert(call.callee.clone());
                    }
                }
            }
        }
        let mut deliveries = Vec::new();
        for (id, code) in cancellations {
            deliveries.extend(self.cancel(id, code, now).1);
        }
        (deliveries, failed)
    }
}

impl Host {
    /// A periodic wakeup is owned by live sessions, never by individual calls.
    pub fn maintain(&self) {
        self.transfers.cleanup();
        if let Ok(mut state) = self.state.lock() {
            let now = Instant::now();
            if now >= state.next_call_poll {
                state.next_call_poll = now
                    .checked_add(self.config.call_poll_interval)
                    .unwrap_or(now);
                state.maintain_calls(now);
                state.flush_subscriptions();
            }
        }
    }
    pub fn invoke(&self, caller: &[u8], request: &Envelope) -> Result<(), ProtocolError> {
        let accepted_at = Instant::now();
        let mut state = self
            .state
            .lock()
            .map_err(|_| ProtocolError::new("internal", "state unavailable"))?;
        state.maintain_calls(Instant::now());
        let session = state
            .sessions
            .get_mut(caller)
            .ok_or_else(|| ProtocolError::new("invalid_session", "session has ended"))?;
        session.accept(request)?;
        session.require(Capability::Invoke)?;
        let bulk = session.bulk;
        let handle = request
            .world
            .filter(|w| session.worlds.contains(w))
            .ok_or_else(|| {
                ProtocolError::new("world_forbidden", "world context missing or not authorized")
            })?;
        let invocation = Invocation::decode(&self.protocol, request)?;
        if invocation.timeout.is_zero() || invocation.timeout > self.config.max_call_duration {
            return Err(ProtocolError::new(
                "bad_deadline",
                "positive bounded relative deadline required",
            ));
        }
        let world_id = state
            .worlds
            .get(&handle)
            .copied()
            .ok_or_else(|| ProtocolError::new("world_forbidden", "world not authorized"))?;
        let world = state.store.world(world_id).map_err(core)?;
        let executable = world.executable_type(&invocation.concrete).map_err(core)?;
        check_fingerprint(world, &invocation.concrete, &invocation.fingerprint)?;
        let permit = match (invocation.target, invocation.entity, executable.kind()) {
            (0, Some(local), DeclarationKind::Behaviour) => {
                let entity = world
                    .entity(EntityId::from_u64(local).ok_or_else(|| {
                        ProtocolError::new("bad_entity", "entity ID zero is reserved")
                    })?)
                    .map_err(core)?;
                let address = world
                    .behaviour_reference(entity, &invocation.concrete)
                    .map_err(core)?;
                world.admit_behaviour(&address).map_err(core)?
            }
            (1, None, DeclarationKind::Service) => world
                .admit_service(
                    &world
                        .service_reference(&invocation.concrete)
                        .map_err(core)?,
                )
                .map_err(core)?,
            _ => {
                return Err(ProtocolError::new(
                    "bad_target",
                    "expected concrete behaviour/entity or service singleton",
                ));
            }
        };
        let schema = MethodSchema::resolve(world, &invocation.concrete, &invocation.method)?;
        let streaming = !schema.stream_elements(world)?.is_empty();
        let arguments = world
            .call_value_codec(EncodingLimits {
                max_bytes: if bulk {
                    self.config.max_bulk_bytes
                } else {
                    self.config.max_message_bytes
                },
                ..Default::default()
            })
            .and_then(|codec| {
                codec
                    .with_stream_limit(self.config.streams_per_call)
                    .inspect(&schema.parameters, &invocation.arguments)
            })
            .map_err(|e| ProtocolError::new("invalid_arguments", e.to_string()))?;
        let callee = state
            .sessions
            .iter()
            .find(|(_, s)| s.connections.get(&handle) == Some(&permit.connection()))
            .map(|(id, _)| id.clone())
            .ok_or_else(|| {
                ProtocolError::new(
                    "implementation_unavailable",
                    "registration has no live transport owner",
                )
            })?;
        state.calls.capacity(caller, &callee)?;
        let dispatch = state
            .calls
            .next
            .checked_add(1)
            .ok_or_else(|| ProtocolError::new("exhausted", "dispatch identity exhausted"))?;
        let frame = Envelope {
            version: protocol::VERSION,
            kind: Kind::Request,
            id: dispatch,
            world: request.world,
            operation: op::DISPATCH,
            body: request.body.clone(),
        };
        if !bulk || state.sessions.get(&callee).is_none_or(|s| !s.bulk) {
            self.protocol.encode(&frame)?;
        }
        let deadline = accepted_at
            .checked_add(invocation.timeout)
            .ok_or_else(|| ProtocolError::new("bad_deadline", "deadline overflow"))?;
        if Instant::now() >= deadline {
            return Err(ProtocolError::new(
                "deadline_exceeded",
                "deadline expired before dispatch",
            ));
        }
        state.streams.check(dispatch, 0, &arguments)?;
        let mut stream_deliveries = Vec::new();
        if streaming {
            stream_deliveries = state
                .streams
                .create_scope(dispatch, handle, caller, &callee, request.id)?;
            state.streams.register(dispatch, 0, arguments)?;
        }
        state.calls.next = dispatch;
        state.calls.entries.insert(
            dispatch,
            Call {
                caller: caller.into(),
                callee: callee.clone(),
                request: Envelope {
                    version: request.version,
                    kind: request.kind,
                    id: request.id,
                    world: request.world,
                    operation: request.operation,
                    body: vec![],
                },
                permit,
                concrete: invocation.concrete,
                method: invocation.method,
                deadline,
                cancelled: None,
                cancel_code: None,
                response_sent: false,
                streaming,
            },
        );
        stream_deliveries.push(Delivery {
            session: callee,
            envelope: Ok(frame),
        });
        state.deliver(stream_deliveries);
        state.reconcile_streams();
        Ok(())
    }
    pub fn cancel_call(
        &self,
        caller: &[u8],
        request: &Envelope,
    ) -> Result<Envelope, ProtocolError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ProtocolError::new("internal", "state unavailable"))?;
        state.maintain_calls(Instant::now());
        let session = state
            .sessions
            .get_mut(caller)
            .ok_or_else(|| ProtocolError::new("invalid_session", "session has ended"))?;
        session.accept(request)?;
        session.require(Capability::Invoke)?;
        let handle = request
            .world
            .filter(|w| session.worlds.contains(w))
            .ok_or_else(|| {
                ProtocolError::new("world_forbidden", "world context missing or not authorized")
            })?;
        let mut args = protocol::into_tuple(
            self.protocol
                .decode_body(&types(vec![primitive("u64")]), &request.body)?,
        )?
        .into_iter();
        let original = protocol::u64_value(args.next())?;
        self.transfers.cancel(caller, request.world, original);
        let id = state
            .calls
            .entries
            .iter()
            .find(|(_, c)| c.caller == caller && c.request.id == original)
            .map(|(id, c)| (*id, c.request.world));
        let changed = match id {
            Some((_, world)) if world != Some(handle) => {
                return Err(ProtocolError::new(
                    "world_context",
                    "call belongs to another world",
                ));
            }
            Some((id, _)) => {
                let (changed, deliveries) = state.calls.cancel(id, "cancelled", Instant::now());
                state.deliver(deliveries);
                state.reconcile_streams();
                changed
            }
            None => false,
        };
        Ok(Envelope {
            version: protocol::VERSION,
            kind: Kind::Reply,
            id: request.id,
            world: request.world,
            operation: request.operation,
            body: self
                .protocol
                .encode_body(&primitive("bool"), &Value::Bool(changed))?,
        })
    }
    /// Completion IDs are server-issued and never participate in client request ordering.
    pub fn complete(&self, callee: &[u8], reply: &Envelope) -> Result<(), ProtocolError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ProtocolError::new("internal", "state unavailable"))?;
        state.maintain_calls(Instant::now());
        state
            .sessions
            .get(callee)
            .ok_or_else(|| ProtocolError::new("invalid_session", "session has ended"))?
            .require(Capability::Execute)?;
        if reply.version != protocol::VERSION
            || reply.operation != op::DISPATCH
            || reply.id == 0
            || !matches!(reply.kind, Kind::Reply | Kind::Error)
            || reply.id > state.calls.next
        {
            return Err(ProtocolError::malformed());
        }
        let Some(call) = state.calls.entries.get(&reply.id) else {
            return Ok(());
        }; // Known retired ID: discard, never reuse.
        if call.callee != callee || call.request.world != reply.world {
            return Err(ProtocolError::new(
                "call_not_owned",
                "completion is not owned by this session/world",
            ));
        }
        if call.cancelled.is_some() {
            state.calls.entries.remove(&reply.id);
            state.reconcile_streams();
            return Ok(());
        }
        if call.response_sent {
            return Ok(());
        }
        let result = if reply.kind == Kind::Error {
            let mut fields = protocol::into_tuple(
                self.protocol
                    .decode_body(&types(vec![text(), text()]), &reply.body)?,
            )?
            .into_iter();
            let _reported_code = protocol::text_value(fields.next())?;
            let message = protocol::text_value(fields.next())?;
            Err(ProtocolError::new("implementation_error", message))
        } else {
            (|| {
                let mut fields = protocol::into_tuple(
                    self.protocol
                        .decode_body(&types(vec![bytes()]), &reply.body)?,
                )?
                .into_iter();
                let encoded = protocol::bytes_value(fields.next())?;
                let world = reply
                    .world
                    .and_then(|h| state.worlds.get(&h))
                    .and_then(|id| state.store.world(*id).ok())
                    .ok_or_else(ProtocolError::malformed)?;
                let schema = MethodSchema::resolve(world, &call.concrete, &call.method)?;
                let decoded = world
                    .call_value_codec(EncodingLimits {
                        max_bytes: self.config.max_bulk_bytes,
                        ..Default::default()
                    })
                    .and_then(|codec| {
                        codec
                            .with_stream_limit(self.config.streams_per_call)
                            .inspect(&schema.result, &encoded)
                    })
                    .map_err(|e| ProtocolError::new("invalid_result", e.to_string()))?;
                state.streams.check(reply.id, 1, &decoded)?;
                Ok((encoded, decoded))
            })()
        };
        let mut call = state
            .calls
            .entries
            .remove(&reply.id)
            .ok_or_else(ProtocolError::malformed)?;
        let result = if Instant::now() >= call.deadline {
            Err(ProtocolError::new(
                "deadline_exceeded",
                "result arrived after deadline",
            ))
        } else {
            result
        };
        let frame = match result {
            Ok((encoded, bindings)) => {
                if call.streaming {
                    state.streams.register(reply.id, 1, bindings)?;
                }
                self.protocol
                    .encode_body(&types(vec![bytes()]), &tuple(vec![Value::Bytes(encoded)]))
                    .map(|body| Envelope {
                        version: protocol::VERSION,
                        kind: Kind::Reply,
                        id: call.request.id,
                        world: call.request.world,
                        operation: op::INVOKE,
                        body,
                    })
                    .and_then(|mut frame| {
                        if state.sessions.get(&call.caller).is_some_and(|s| s.bulk) {
                            if crate::network::bulk::external(
                                &frame,
                                self.config.max_message_bytes / 2,
                            ) {
                                let live = state
                                    .sessions
                                    .get(&call.caller)
                                    .ok_or_else(ProtocolError::malformed)?
                                    .kill
                                    .subscribe();
                                self.transfers.outgoing_until(
                                    &call.caller,
                                    live,
                                    &mut frame,
                                    call.deadline,
                                )?;
                            }
                            Ok(frame)
                        } else {
                            self.protocol.encode(&frame).map(|_| frame)
                        }
                    })
            }
            Err(error) => self.protocol.error(&call.request, error),
        };
        let frame = match frame {
            Ok(frame) => Ok(frame),
            Err(_) => self.protocol.error(
                &call.request,
                ProtocolError::new("result_limit", "result exceeds response frame limit"),
            ),
        };
        let caller = call.caller.clone();
        let successful = frame.as_ref().is_ok_and(|f| f.kind == Kind::Reply);
        if call.streaming && successful {
            call.response_sent = true;
            state.calls.entries.insert(reply.id, call);
        }
        state.deliver(vec![Delivery {
            session: caller,
            envelope: frame,
        }]);
        state.reconcile_streams();
        Ok(())
    }
}
