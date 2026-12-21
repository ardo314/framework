use crate::network::{
    Capability, ServerConfig,
    protocol::{
        self, Envelope, Kind, Protocol, ProtocolError, bytes, list, op, option_type, primitive,
        text, tuple, types,
    },
    state::{Host, Revision, Session},
};
use crate::{
    ComponentType, EncodingLimits, EntityFilter, EntityHandle, EntityId, Error,
    PluginLifecycleStatus, Presence, Query, QueryDirection, QueryLimits, RelationshipMatch,
    RelationshipStep, Value, World, WorldState,
};
use framework_schema::{SchemaSource, ValueType, compile_packages};

pub(crate) fn core(error: Error) -> ProtocolError {
    let message = match &error {
        Error::EntityNotFound { entity, .. } => format!("entity {entity} not found"),
        Error::WorldMismatch { .. }
        | Error::WorldNotFound(_)
        | Error::ExecutionConnectionNotFound(_) => "invalid world/session context".into(),
        _ => error.to_string(),
    };
    let code = match error {
        Error::EntityNotFound { .. } => "entity_not_found",
        Error::InvalidEntityKey => "invalid_entity_key",
        Error::EntityKeyConflict => "entity_key_conflict",
        Error::ComponentRevisionConflict => "revision_conflict",
        Error::ImplementationAlreadyRegistered(_) => "already_registered",
        Error::DeclarationInUse(_) => "in_use",
        Error::InvalidValue { .. } => "invalid_value",
        Error::QueryLimitExceeded { .. } => "result_limit",
        Error::SchemaConflict { .. } => "schema_conflict",
        Error::WorldExecutionDisabled(_) => "world_inactive",
        Error::PluginNotReady(_) => "plugin_not_ready",
        Error::ImplementationUnavailable(_) => "implementation_unavailable",
        _ => "world_error",
    };
    ProtocolError::new(code, message)
}
fn invalid() -> ProtocolError {
    ProtocolError::malformed()
}
fn body(
    protocol: &Protocol,
    request: &Envelope,
    shape: Vec<ValueType>,
) -> Result<std::vec::IntoIter<Value>, ProtocolError> {
    Ok(protocol::into_tuple(protocol.decode_body(&types(shape), &request.body)?)?.into_iter())
}
fn next(values: &mut impl Iterator<Item = Value>) -> Result<Value, ProtocolError> {
    values.next().ok_or_else(invalid)
}
fn array(value: Value) -> Result<Vec<Value>, ProtocolError> {
    protocol::into_list(value)
}
fn u64v(values: &mut impl Iterator<Item = Value>) -> Result<u64, ProtocolError> {
    protocol::u64_value(values.next())
}
fn u8v(values: &mut impl Iterator<Item = Value>) -> Result<u8, ProtocolError> {
    protocol::u8_value(values.next())
}
fn string(values: &mut impl Iterator<Item = Value>) -> Result<String, ProtocolError> {
    protocol::text_value(values.next())
}
fn boolv(value: Value) -> Result<bool, ProtocolError> {
    match value {
        Value::Bool(v) => Ok(v),
        _ => Err(invalid()),
    }
}
fn optional_bytes(value: Value) -> Result<Option<Vec<u8>>, ProtocolError> {
    match value {
        Value::Option(v) => v.map(|v| protocol::bytes_value(Some(*v))).transpose(),
        _ => Err(invalid()),
    }
}
fn local_id(id: u64) -> Result<EntityId, ProtocolError> {
    EntityId::from_u64(id)
        .ok_or_else(|| ProtocolError::new("bad_entity", "entity ID zero is reserved"))
}
pub(crate) fn entity(world: &World, id: u64) -> Result<EntityHandle, ProtocolError> {
    world.entity(local_id(id)?).map_err(core)
}
fn component(world: &World, id: &str, fingerprint: &str) -> Result<ComponentType, ProtocolError> {
    let component = world.component_type(id).map_err(core)?;
    check_fingerprint(world, id, fingerprint)?;
    Ok(component)
}
pub(crate) fn check_fingerprint(
    world: &World,
    id: &str,
    fingerprint: &str,
) -> Result<(), ProtocolError> {
    let package = id
        .rsplit_once('/')
        .map(|(package, _)| package)
        .ok_or_else(invalid)?;
    if world
        .package(package)
        .is_none_or(|p| p.fingerprint() != fingerprint)
    {
        return Err(ProtocolError::new(
            "fingerprint_mismatch",
            "exact package fingerprint required",
        ));
    }
    Ok(())
}
fn app_limits(config: &ServerConfig) -> EncodingLimits {
    EncodingLimits {
        max_bytes: config.max_message_bytes,
        ..Default::default()
    }
}
fn revision(
    session: &Session,
    token: Option<Vec<u8>>,
    world: u64,
    entity: u64,
    component: &str,
) -> Result<Option<crate::ComponentRevision>, ProtocolError> {
    token
        .map(|token| {
            let revision = session
                .revisions
                .get(&token)
                .filter(|r| r.world == world && r.entity == entity && r.component == component)
                .ok_or_else(|| {
                    ProtocolError::new(
                        "revision_handle",
                        "unknown, expired or differently scoped revision handle",
                    )
                })?;
            Ok(revision.revision.clone())
        })
        .transpose()
}
fn lifecycle_body(world: &World) -> Value {
    tuple(vec![
        Value::U8(match world.state() {
            WorldState::Inactive => 0,
            WorldState::Running => 1,
            WorldState::Paused => 2,
        }),
        Value::U64(world.lifecycle_request().generation()),
    ])
}
fn lifecycle_type() -> ValueType {
    types(vec![primitive("u8"), primitive("u64")])
}

impl Host {
    pub fn dispatch(&self, id: &[u8], request: &Envelope) -> Result<Envelope, ProtocolError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ProtocolError::new("internal", "state unavailable"))?;
        let session = state
            .sessions
            .get_mut(id)
            .ok_or_else(|| ProtocolError::new("invalid_session", "session has ended"))?;
        session.accept(request)?;
        if request.operation == op::WORLDS {
            if request.world.is_some() {
                return Err(ProtocolError::new(
                    "world_context",
                    "world list has no world context",
                ));
            }
            body(&self.protocol, request, vec![])?;
            let result = Value::List(session.worlds.iter().copied().map(Value::U64).collect());
            return self.reply(request, &list(primitive("u64")), &result);
        }
        let handle = request
            .world
            .filter(|world| session.worlds.contains(world))
            .ok_or_else(|| {
                ProtocolError::new("world_forbidden", "world context missing or not authorized")
            })?;
        let crate::network::state::State {
            store,
            worlds,
            sessions,
            ..
        } = &mut *state;
        let world_id = worlds
            .get(&handle)
            .copied()
            .ok_or_else(|| ProtocolError::new("world_forbidden", "world not authorized"))?;
        let world = store.world_mut(world_id).map_err(core)?;
        let session = sessions
            .get_mut(id)
            .ok_or_else(|| ProtocolError::new("invalid_session", "session has ended"))?;
        let before = world.lifecycle_request();
        let result = execute(
            &self.protocol,
            &self.config,
            id,
            handle,
            session,
            world,
            request,
        );
        let changed = before != world.lifecycle_request();
        let notification = if changed {
            Some(
                self.protocol
                    .encode_body(&lifecycle_type(), &lifecycle_body(world))?,
            )
        } else {
            None
        };
        let reply = result.and_then(|(shape, value)| self.reply(request, &shape, &value));
        // Publish even on operation/reply errors: an execution connection may already
        // have been created, or a mutation committed before response encoding failed.
        if matches!(
            request.operation,
            op::INSTALL
                | op::ENSURE_SCHEMAS
                | op::CREATE_ENTITY
                | op::GET_OR_CREATE_ENTITY
                | op::DELETE_ENTITY
                | op::SET_COMPONENT
                | op::REMOVE_COMPONENT
                | op::ATTACH_BEHAVIOUR
                | op::DETACH_BEHAVIOUR
                | op::DECLARE_SINGLETON
                | op::REMOVE_SINGLETON
                | op::REGISTER
                | op::REGISTER_CHECKED
                | op::UNREGISTER
                | op::LIFECYCLE
                | op::REPORT_LIFECYCLE
                | op::RELATIONSHIP
        ) {
            state.refresh_subscriptions(handle);
        }
        if let Some(body) = notification {
            state.notify(
                handle,
                Envelope {
                    version: protocol::VERSION,
                    kind: Kind::Notification,
                    id: 0,
                    world: Some(handle),
                    operation: op::LIFECYCLE_CHANGED,
                    body,
                },
            );
        }
        state.maintain_calls(std::time::Instant::now());
        reply
    }
    fn reply(
        &self,
        request: &Envelope,
        shape: &ValueType,
        value: &Value,
    ) -> Result<Envelope, ProtocolError> {
        let envelope = Envelope {
            version: protocol::VERSION,
            kind: Kind::Reply,
            id: request.id,
            world: request.world,
            operation: request.operation,
            body: self.protocol.encode_body(shape, value)?,
        };
        self.protocol.encode(&envelope)?; // Check the complete frame before releasing state.
        Ok(envelope)
    }
}

fn execute(
    protocol: &Protocol,
    config: &ServerConfig,
    session_id: &[u8],
    handle: u64,
    session: &mut Session,
    world: &mut World,
    request: &Envelope,
) -> Result<(ValueType, Value), ProtocolError> {
    let capability = match request.operation {
        op::SCHEMAS
        | op::SCHEMA_SOURCES
        | op::GET_COMPONENT
        | op::QUERY
        | op::INSTANCES
        | op::BROWSE => Some(Capability::Read),
        op::INSTALL => Some(Capability::InstallSchema),
        op::REGISTER | op::REGISTER_CHECKED | op::UNREGISTER | op::REPORT_LIFECYCLE => {
            Some(Capability::Execute)
        }
        op::LIFECYCLE | op::RELATIONSHIP | op::ENSURE_SCHEMAS => None,
        op::CREATE_ENTITY
        | op::GET_OR_CREATE_ENTITY
        | op::DELETE_ENTITY
        | op::SET_COMPONENT
        | op::REMOVE_COMPONENT
        | op::ATTACH_BEHAVIOUR
        | op::DETACH_BEHAVIOUR
        | op::DECLARE_SINGLETON
        | op::REMOVE_SINGLETON => Some(Capability::Write),
        _ => {
            return Err(ProtocolError::new(
                "unsupported_operation",
                "operation is not implemented",
            ));
        }
    };
    if let Some(capability) = capability {
        session.require(capability)?;
    }
    let empty = || (types(vec![]), tuple(vec![]));
    match request.operation {
        op::SCHEMAS | op::SCHEMA_SOURCES => {
            body(protocol, request, vec![])?;
            let mut used = 0usize;
            let mut packages = Vec::new();
            for package in world.packages() {
                let content = if request.operation == op::SCHEMA_SOURCES {
                    package.reflection_source().as_bytes()
                } else {
                    package.canonical_bytes()
                };
                used = used.saturating_add(content.len());
                if used > config.max_message_bytes / 2 || packages.len() >= config.max_query_results
                {
                    return Err(ProtocolError::new(
                        "result_limit",
                        "reflection exceeds inline response limit",
                    ));
                }
                packages.push(tuple(vec![
                    Value::String(package.schema().package.clone()),
                    Value::String(package.fingerprint().into()),
                    Value::Bytes(content.to_vec()),
                ]));
            }
            Ok((
                list(types(vec![text(), text(), bytes()])),
                Value::List(packages),
            ))
        }
        op::INSTALL => {
            let mut values = body(protocol, request, vec![list(text())])?;
            let sources = array(next(&mut values)?)?;
            if sources.is_empty() || sources.len() > 16 {
                return Err(ProtocolError::new(
                    "source_limit",
                    "expected 1..16 schema sources",
                ));
            }
            let texts: Vec<_> = sources
                .into_iter()
                .map(|v| protocol::text_value(Some(v)))
                .collect::<Result<_, _>>()?;
            let names: Vec<_> = (0..texts.len())
                .map(|i| format!("network-{i}.framework"))
                .collect();
            let inputs: Vec<_> = names
                .iter()
                .zip(&texts)
                .map(|(name, text)| SchemaSource { name, text })
                .collect();
            let compiled = compile_packages(&inputs)
                .map_err(|error| ProtocolError::new("schema_error", error.to_string()))?;
            world.install_packages(&compiled).map_err(core)?;
            Ok(empty())
        }
        op::ENSURE_SCHEMAS => {
            session.require(Capability::Read)?;
            let mut values = body(
                protocol,
                request,
                vec![list(types(vec![text(), text(), text()]))],
            )?;
            let sources = array(next(&mut values)?)?;
            if sources.is_empty() || sources.len() > config.max_query_results {
                return Err(ProtocolError::new(
                    "source_limit",
                    "invalid schema source count",
                ));
            }
            let mut expected = std::collections::BTreeMap::new();
            let mut missing = false;
            for value in sources {
                let mut fields = protocol::into_tuple(value)?.into_iter();
                let id = string(&mut fields)?;
                let fingerprint = string(&mut fields)?;
                let source = string(&mut fields)?;
                if let Some(installed) = world.package(&id) {
                    if installed.fingerprint() != fingerprint {
                        return Err(ProtocolError::new(
                            "schema_conflict",
                            "installed schema fingerprint differs",
                        ));
                    }
                } else {
                    missing = true;
                }
                if expected.insert(id, (fingerprint, source)).is_some() {
                    return Err(invalid());
                }
            }
            if missing {
                session.require(Capability::InstallSchema)?;
                let inputs: Vec<_> = expected
                    .iter()
                    .map(|(name, (_, text))| SchemaSource { name, text })
                    .collect();
                let compiled = compile_packages(&inputs)
                    .map_err(|error| ProtocolError::new("schema_error", error.to_string()))?;
                if compiled.packages().len() != expected.len()
                    || compiled.packages().iter().any(|package| {
                        expected
                            .get(&package.schema().package)
                            .is_none_or(|(fingerprint, _)| package.fingerprint() != fingerprint)
                    })
                {
                    return Err(ProtocolError::new(
                        "schema_conflict",
                        "source bundle does not match expected schema fingerprints",
                    ));
                }
                world.install_packages(&compiled).map_err(core)?;
            }
            Ok(empty())
        }
        op::CREATE_ENTITY => {
            body(protocol, request, vec![])?;
            Ok((
                primitive("u64"),
                Value::U64(world.create_entity().map_err(core)?.id().to_u64()),
            ))
        }
        op::GET_OR_CREATE_ENTITY => {
            let mut values = body(protocol, request, vec![text(), primitive("u64")])?;
            let key = string(&mut values)?;
            let existing = u64v(&mut values)?;
            let existing = if existing == 0 {
                None
            } else {
                Some(entity(world, existing)?)
            };
            Ok((
                primitive("u64"),
                Value::U64(
                    world
                        .get_or_create_entity(&key, existing)
                        .map_err(core)?
                        .id()
                        .to_u64(),
                ),
            ))
        }
        op::DELETE_ENTITY => {
            let mut values = body(protocol, request, vec![primitive("u64")])?;
            world
                .delete_entity(entity(world, u64v(&mut values)?)?)
                .map_err(core)?;
            Ok(empty())
        }
        op::GET_COMPONENT => {
            let mut values = body(protocol, request, vec![primitive("u64"), text(), text()])?;
            let local = u64v(&mut values)?;
            let id = string(&mut values)?;
            let fingerprint = string(&mut values)?;
            let component = component(world, &id, &fingerprint)?;
            let entity = entity(world, local)?;
            let read = world
                .component_with_revision(entity, &component)
                .map_err(core)?;
            let codec = world
                .value_codec(app_limits(config))
                .map_err(|e| ProtocolError::new("value_error", e.to_string()))?;
            let encoded = read
                .value
                .map(|v| codec.encode_component(&component, v))
                .transpose()
                .map_err(|e| ProtocolError::new("value_error", e.to_string()))?;
            let token = session.add_revision(
                session_id,
                Revision {
                    world: handle,
                    entity: local,
                    component: id,
                    revision: read.revision,
                },
                config.revision_handles,
            )?;
            Ok((
                types(vec![option_type(bytes()), bytes()]),
                tuple(vec![
                    protocol::optional(encoded.map(Value::Bytes)),
                    Value::Bytes(token),
                ]),
            ))
        }
        op::SET_COMPONENT | op::REMOVE_COMPONENT => {
            let set = request.operation == op::SET_COMPONENT;
            let mut shape = vec![primitive("u64"), text(), text()];
            if set {
                shape.push(bytes());
            }
            shape.push(option_type(bytes()));
            let mut values = body(protocol, request, shape)?;
            let local = u64v(&mut values)?;
            let id = string(&mut values)?;
            let fingerprint = string(&mut values)?;
            let component = component(world, &id, &fingerprint)?;
            let entity = entity(world, local)?;
            let encoded = if set {
                Some(protocol::bytes_value(values.next())?)
            } else {
                None
            };
            let expected = revision(
                session,
                optional_bytes(next(&mut values)?)?,
                handle,
                local,
                &id,
            )?;
            if let Some(encoded) = encoded {
                let value = world
                    .value_codec(app_limits(config))
                    .map_err(|e| ProtocolError::new("value_error", e.to_string()))?
                    .decode_component(&component, &encoded)
                    .map_err(|e| ProtocolError::new("value_error", e.to_string()))?;
                match expected {
                    Some(expected) => {
                        world.compare_set_component(entity, &component, &expected, value)
                    }
                    None => world.set_component(entity, &component, value),
                }
                .map_err(core)?;
                Ok(empty())
            } else {
                let removed = match expected {
                    Some(expected) => world.compare_remove_component(entity, &component, &expected),
                    None => world.remove_component(entity, &component),
                }
                .map_err(core)?
                .is_some();
                Ok((primitive("bool"), Value::Bool(removed)))
            }
        }
        op::QUERY => query(protocol, config, world, request),
        op::INSTANCES => instances(protocol, config, world, request),
        op::BROWSE => {
            let browse = super::browse::Browse::decode(protocol, &request.body)?;
            Ok((super::browse::page_type(), browse.page(config, world)?))
        }
        op::ATTACH_BEHAVIOUR | op::DETACH_BEHAVIOUR => {
            let mut values = body(protocol, request, vec![primitive("u64"), text()])?;
            let entity = entity(world, u64v(&mut values)?)?;
            let concrete = string(&mut values)?;
            if request.operation == op::ATTACH_BEHAVIOUR {
                world.attach_behaviour(entity, &concrete).map_err(core)?;
                Ok(empty())
            } else {
                let address = world.behaviour_reference(entity, &concrete).map_err(core)?;
                Ok((
                    primitive("bool"),
                    Value::Bool(world.detach_behaviour(&address).map_err(core)?),
                ))
            }
        }
        op::DECLARE_SINGLETON | op::REMOVE_SINGLETON => {
            let mut values = body(protocol, request, vec![primitive("u8"), text()])?;
            let kind = u8v(&mut values)?;
            let concrete = string(&mut values)?;
            if kind > 1 {
                return Err(invalid());
            }
            if request.operation == op::DECLARE_SINGLETON {
                if kind == 0 {
                    world.declare_service(&concrete).map_err(core)?;
                } else {
                    world.declare_system(&concrete).map_err(core)?;
                }
                Ok(empty())
            } else {
                let removed = if kind == 0 {
                    let address = world.service_reference(&concrete).map_err(core)?;
                    world.remove_service(&address).map_err(core)?
                } else {
                    let address = world.system_reference(&concrete).map_err(core)?;
                    world.remove_system(&address).map_err(core)?
                };
                Ok((primitive("bool"), Value::Bool(removed)))
            }
        }
        op::REGISTER | op::REGISTER_CHECKED | op::UNREGISTER => {
            let mut values = body(
                protocol,
                request,
                if request.operation == op::REGISTER_CHECKED {
                    vec![text(), text()]
                } else {
                    vec![text()]
                },
            )?;
            let concrete = string(&mut values)?;
            if request.operation == op::REGISTER_CHECKED {
                check_fingerprint(world, &concrete, &string(&mut values)?)?;
            }
            let executable = world.executable_type(&concrete).map_err(core)?;
            if request.operation != op::UNREGISTER {
                let existing = session.connections.get(&handle).copied();
                let connection = match existing {
                    Some(connection) => connection,
                    None => world.connect_execution().map_err(core)?,
                };
                if let Err(error) = world.register_implementation(connection, &executable) {
                    if existing.is_none() {
                        world.disconnect_execution(connection).map_err(core)?;
                    }
                    return Err(core(error));
                }
                session.connections.insert(handle, connection);
            } else {
                let connection = session.connections.get(&handle).copied().ok_or_else(|| {
                    ProtocolError::new("not_owner", "session owns no execution in this world")
                })?;
                world
                    .unregister_implementation(connection, &executable)
                    .map_err(core)?;
            }
            Ok((lifecycle_type(), lifecycle_body(world)))
        }
        op::LIFECYCLE => {
            let mut values = body(protocol, request, vec![primitive("u8")])?;
            match u8v(&mut values)? {
                0 => {
                    session.require(Capability::Read)?;
                }
                action @ 1..=3 => {
                    session.require(Capability::Lifecycle)?;
                    match action {
                        1 => world.start(),
                        2 => world.pause(),
                        _ => world.stop(),
                    }
                    .map_err(core)?;
                }
                _ => return Err(invalid()),
            }
            Ok((lifecycle_type(), lifecycle_body(world)))
        }
        op::REPORT_LIFECYCLE => {
            let mut values = body(
                protocol,
                request,
                vec![primitive("u64"), primitive("u8"), text()],
            )?;
            let generation = u64v(&mut values)?;
            let status = u8v(&mut values)?;
            let message = string(&mut values)?;
            let connection = session.connections.get(&handle).copied().ok_or_else(|| {
                ProtocolError::new("not_owner", "session owns no execution in this world")
            })?;
            let current = world.lifecycle_request();
            if current.generation() != generation {
                return Err(ProtocolError::new(
                    "stale_lifecycle",
                    "lifecycle generation has changed",
                ));
            }
            let status = match status {
                0 => PluginLifecycleStatus::Pending,
                1 => PluginLifecycleStatus::Ready,
                2 => PluginLifecycleStatus::Failed(message),
                _ => return Err(invalid()),
            };
            world
                .report_lifecycle(connection, current, status)
                .map_err(core)?;
            Ok(empty())
        }
        op::RELATIONSHIP => relationships(protocol, config, session, world, request),
        _ => Err(ProtocolError::new(
            "unsupported_operation",
            "operation is not implemented",
        )),
    }
}

fn predicates(world: &World, value: Value) -> Result<Vec<Presence>, ProtocolError> {
    array(value)?
        .into_iter()
        .map(|v| {
            let mut values = protocol::into_tuple(v)?.into_iter();
            let kind = u8v(&mut values)?;
            let id = string(&mut values)?;
            match kind {
                0 => Ok(Presence::Component(
                    world.component_type(&id).map_err(core)?,
                )),
                1 => Ok(Presence::Behaviour(
                    world.executable_type(&id).map_err(core)?,
                )),
                2 => Ok(Presence::Interface(id)),
                _ => Err(invalid()),
            }
        })
        .collect()
}
fn filter(world: &World, value: Value) -> Result<EntityFilter, ProtocolError> {
    let mut values = protocol::into_tuple(value)?.into_iter();
    let all = predicates(world, next(&mut values)?)?;
    let any = predicates(world, next(&mut values)?)?;
    let none = predicates(world, next(&mut values)?)?;
    let Value::Option(ids) = next(&mut values)? else {
        return Err(invalid());
    };
    let entities = ids
        .map(|ids| {
            array(*ids)?
                .into_iter()
                .map(|id| {
                    local_id(protocol::u64_value(Some(id))?).map(|id| world.entity_address(id))
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    Ok(EntityFilter {
        all,
        any,
        none,
        entities,
    })
}
fn query(
    protocol: &Protocol,
    config: &ServerConfig,
    world: &World,
    request: &Envelope,
) -> Result<(ValueType, Value), ProtocolError> {
    let (query, columns) = decode_query(protocol, world, &request.body)?;
    let rows = query_rows(config, world, &query)?;
    Ok((
        protocol::query_result_type(),
        tuple(vec![Value::List(columns), Value::List(rows)]),
    ))
}

pub(crate) fn decode_query(
    protocol: &Protocol,
    world: &World,
    encoded: &[u8],
) -> Result<(Query, Vec<Value>), ProtocolError> {
    let mut values =
        protocol::into_tuple(protocol.decode_body(&protocol::query_type(), encoded)?)?.into_iter();
    let root_filter = filter(world, next(&mut values)?)?;
    let columns = array(next(&mut values)?)?;
    let mut project = Vec::new();
    for column in &columns {
        let mut values = protocol::into_tuple(column.clone())?.into_iter();
        let id = string(&mut values)?;
        let fingerprint = string(&mut values)?;
        project.push(component(world, &id, &fingerprint)?);
    }
    let mut related = Vec::new();
    for related_value in array(next(&mut values)?)? {
        let mut values = protocol::into_tuple(related_value)?.into_iter();
        let mut path = Vec::new();
        for step in array(next(&mut values)?)? {
            let mut values = protocol::into_tuple(step)?.into_iter();
            let id = string(&mut values)?;
            let incoming = boolv(next(&mut values)?)?;
            path.push(RelationshipStep {
                relationship: world.relationship_type(&id).map_err(core)?,
                direction: if incoming {
                    QueryDirection::Incoming
                } else {
                    QueryDirection::Outgoing
                },
            });
        }
        related.push(RelationshipMatch {
            path,
            target: filter(world, next(&mut values)?)?,
        });
    }
    let query = Query {
        filter: root_filter,
        project,
        related,
    };
    Ok((query, columns))
}

pub(crate) fn query_rows(
    config: &ServerConfig,
    world: &World,
    query: &Query,
) -> Result<Vec<Value>, ProtocolError> {
    let result = world
        .query_with_limits(
            query,
            QueryLimits {
                max_results: config.max_query_results,
                ..Default::default()
            },
        )
        .map_err(core)?;
    let codec = world
        .value_codec(app_limits(config))
        .map_err(|e| ProtocolError::new("value_error", e.to_string()))?;
    let mut rows = Vec::new();
    let mut used = 0usize;
    for row in result.rows() {
        let mut cells = Vec::new();
        for (component, value) in query.project.iter().zip(&row.components) {
            let encoded = value
                .map(|v| codec.encode_component(component, v))
                .transpose()
                .map_err(|e| ProtocolError::new("value_error", e.to_string()))?;
            used = used.saturating_add(encoded.as_ref().map_or(0, Vec::len));
            if used > config.max_message_bytes / 2 {
                return Err(ProtocolError::new(
                    "result_limit",
                    "query exceeds inline response limit",
                ));
            }
            cells.push(protocol::optional(encoded.map(Value::Bytes)));
        }
        rows.push(tuple(vec![
            Value::U64(row.entity.id().to_u64()),
            Value::List(cells),
        ]));
    }
    Ok(rows)
}

fn instances(
    protocol: &Protocol,
    config: &ServerConfig,
    world: &World,
    request: &Envelope,
) -> Result<(ValueType, Value), ProtocolError> {
    let mut args = body(protocol, request, vec![option_type(primitive("u64"))])?;
    let Value::Option(selected) = next(&mut args)? else {
        return Err(invalid());
    };
    let selected = match selected {
        Some(id) => Some(entity(world, protocol::u64_value(Some(*id))?)?),
        None => None,
    };
    Ok((
        protocol::instances_type(),
        instance_snapshot(config, world, selected)?,
    ))
}

pub(crate) fn instance_snapshot(
    config: &ServerConfig,
    world: &World,
    selected: Option<EntityHandle>,
) -> Result<Value, ProtocolError> {
    let work_limit = QueryLimits::default().max_work;
    let entities = selected
        .into_iter()
        .chain(world.entities().take(if selected.is_some() {
            0
        } else {
            work_limit + 1
        }));
    let mut used = 0usize;
    let mut checked_name = |name: &str| -> Result<Value, ProtocolError> {
        used = used.saturating_add(name.len());
        if used > config.max_message_bytes / 2 {
            return Err(ProtocolError::new(
                "result_limit",
                "instance metadata exceeds inline limit",
            ));
        }
        Ok(Value::String(name.into()))
    };
    let status = |status| {
        Value::U8(match status {
            crate::InstanceStatus::Absent => 0,
            crate::InstanceStatus::Unavailable => 1,
            crate::InstanceStatus::Available => 2,
        })
    };
    let mut behaviours = Vec::new();
    for (index, entity) in entities.enumerate() {
        if index >= work_limit {
            return Err(ProtocolError::new(
                "result_limit",
                "instance scan exceeds work limit",
            ));
        }
        for address in world.behaviours(entity).map_err(core)? {
            if behaviours.len() >= config.max_query_results {
                return Err(ProtocolError::new(
                    "result_limit",
                    "too many behaviour instances",
                ));
            }
            behaviours.push(tuple(vec![
                Value::U64(entity.id().to_u64()),
                checked_name(address.concrete_type())?,
                status(world.behaviour_status(&address).map_err(core)?),
            ]));
        }
    }
    let mut services = Vec::new();
    for address in world.services() {
        if services.len() >= config.max_query_results {
            return Err(ProtocolError::new("result_limit", "too many services"));
        }
        services.push(tuple(vec![
            checked_name(address.concrete_type())?,
            status(world.service_status(&address).map_err(core)?),
        ]));
    }
    let mut systems = Vec::new();
    for address in world.systems() {
        if systems.len() >= config.max_query_results {
            return Err(ProtocolError::new("result_limit", "too many systems"));
        }
        systems.push(tuple(vec![
            checked_name(address.concrete_type())?,
            status(world.system_status(&address).map_err(core)?),
        ]));
    }
    let mut reports = Vec::new();
    for (_, report) in world.plugin_lifecycle_statuses() {
        if reports.len() >= config.max_query_results {
            return Err(ProtocolError::new(
                "result_limit",
                "too many lifecycle reports",
            ));
        }
        let (kind, message) = match report {
            PluginLifecycleStatus::Pending => (0, ""),
            PluginLifecycleStatus::Ready => (1, ""),
            PluginLifecycleStatus::Failed(message) => (2, message.as_str()),
        };
        reports.push(tuple(vec![Value::U8(kind), checked_name(message)?]));
    }
    Ok(tuple(vec![
        Value::List(behaviours),
        Value::List(services),
        Value::List(systems),
        Value::List(reports),
    ]))
}

fn relationships(
    protocol: &Protocol,
    config: &ServerConfig,
    session: &Session,
    world: &mut World,
    request: &Envelope,
) -> Result<(ValueType, Value), ProtocolError> {
    let mut values = body(
        protocol,
        request,
        vec![primitive("u8"), primitive("u64"), text(), primitive("u64")],
    )?;
    let action = u8v(&mut values)?;
    let source = u64v(&mut values)?;
    let kind = string(&mut values)?;
    let target = u64v(&mut values)?;
    match action {
        0 | 1 => {
            session.require(Capability::Write)?;
            let source = entity(world, source)?;
            let target = entity(world, target)?;
            let relationship = world.relationship_type(&kind).map_err(core)?;
            let changed = if action == 0 {
                world.add_relationship(source, &relationship, target)
            } else {
                world.remove_relationship(source, &relationship, target)
            }
            .map_err(core)?;
            Ok((primitive("bool"), Value::Bool(changed)))
        }
        2 => {
            session.require(Capability::Read)?;
            let mut edges = Vec::new();
            for edge in world.relationships() {
                if edges.len() >= config.max_query_results {
                    return Err(ProtocolError::new(
                        "result_limit",
                        "relationship result exceeds limit",
                    ));
                }
                edges.push(tuple(vec![
                    Value::U64(edge.source().id().to_u64()),
                    Value::String(edge.relationship_type().id().into()),
                    Value::U64(edge.target().id().to_u64()),
                ]));
            }
            Ok((
                list(types(vec![primitive("u64"), text(), primitive("u64")])),
                Value::List(edges),
            ))
        }
        _ => Err(invalid()),
    }
}
