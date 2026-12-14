//! Schema-validated live events from concrete implementation owners.
use crate::network::{
    Capability, contracts,
    operations::{check_fingerprint, core},
    protocol::{self, Envelope, Kind, Protocol, ProtocolError, tuple, types},
    state::Host,
    subscriptions::frame,
};
use crate::{EncodingLimits, ExecutionConnection, InstanceStatus, Value, World};
use framework_schema::{DeclarationKind, ValueType};

/// Canonical declaration identity makes inherited contract views share one feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EventKey {
    entity: Option<u64>,
    concrete: String,
    event_id: String,
}

/// A concrete instance viewed through its own or an inherited event contract.
/// A contract never selects an implementation or acts as an anonymous event bus.
#[derive(Debug, Clone)]
pub struct EventSource {
    /// Behaviour 0 or service 1. Interface events require a concrete instance.
    pub target: u8,
    pub entity: Option<u64>,
    pub concrete: String,
    pub fingerprint: String,
    pub contract: String,
    pub contract_fingerprint: String,
    pub event: String,
}
impl EventSource {
    /// Encodes the source descriptor, separately from application payload bytes.
    #[cfg(test)]
    pub fn value(&self) -> Value {
        tuple(vec![
            Value::U8(self.target),
            protocol::optional(self.entity.map(Value::U64)),
            Value::String(self.concrete.clone()),
            Value::String(self.fingerprint.clone()),
            Value::String(self.contract.clone()),
            Value::String(self.contract_fingerprint.clone()),
            Value::String(self.event.clone()),
        ])
    }
    /// Decodes source metadata. Schema identity and contract checks require a world.
    pub fn decode(protocol: &Protocol, encoded: &[u8]) -> Result<Self, ProtocolError> {
        Self::from_value(protocol.decode_body(&protocol::event_source_type(), encoded)?)
    }
    pub(crate) fn from_value(value: Value) -> Result<Self, ProtocolError> {
        let mut fields = protocol::into_tuple(value)?.into_iter();
        let target = protocol::u8_value(fields.next())?;
        let entity = match fields.next() {
            Some(Value::Option(value)) => {
                value.map(|v| protocol::u64_value(Some(*v))).transpose()?
            }
            _ => return Err(ProtocolError::malformed()),
        };
        Ok(Self {
            target,
            entity,
            concrete: protocol::text_value(fields.next())?,
            fingerprint: protocol::text_value(fields.next())?,
            contract: protocol::text_value(fields.next())?,
            contract_fingerprint: protocol::text_value(fields.next())?,
            event: protocol::text_value(fields.next())?,
        })
    }
    /// Resolves an exact installed event payload, without requiring execution availability.
    /// This validates schema/contract identity, not publication permission or instance existence.
    #[cfg(test)]
    pub fn payload_type(&self, world: &World) -> Result<ValueType, ProtocolError> {
        self.resolve_contract(world).map(|(_, payload)| payload)
    }
    pub(crate) fn resolve_contract(
        &self,
        world: &World,
    ) -> Result<(EventKey, ValueType), ProtocolError> {
        let executable = world.executable_type(&self.concrete).map_err(core)?;
        match (self.target, self.entity, executable.kind()) {
            (0, Some(id), DeclarationKind::Behaviour) if id != 0 => {}
            (1, None, DeclarationKind::Service) => {}
            _ => {
                return Err(ProtocolError::new(
                    "bad_target",
                    "expected concrete behaviour/entity or service singleton",
                ));
            }
        }
        check_fingerprint(world, &self.concrete, &self.fingerprint)?;
        check_fingerprint(world, &self.contract, &self.contract_fingerprint)?;
        let (origin, payload) =
            contracts::event(world, &self.concrete, &self.contract, &self.event)?;
        Ok((
            EventKey {
                entity: self.entity,
                concrete: self.concrete.clone(),
                event_id: format!("{origin}/{}", self.event),
            },
            payload.clone(),
        ))
    }
    pub(crate) fn instance_owner(
        &self,
        world: &World,
    ) -> Result<Option<ExecutionConnection>, ProtocolError> {
        let status = match (self.target, self.entity) {
            (0, Some(local)) => {
                let entity = crate::network::operations::entity(world, local)?;
                let address = world
                    .behaviour_reference(entity, &self.concrete)
                    .map_err(core)?;
                world.behaviour_status(&address).map_err(core)?
            }
            (1, None) => {
                let address = world.service_reference(&self.concrete).map_err(core)?;
                world.service_status(&address).map_err(core)?
            }
            _ => return Err(ProtocolError::malformed()),
        };
        if status == InstanceStatus::Absent {
            return Err(ProtocolError::new(
                "instance_not_found",
                "event source instance does not exist",
            ));
        }
        let executable = world.executable_type(&self.concrete).map_err(core)?;
        world.implementation_owner(&executable).map_err(core)
    }
    /// Encodes one typed value in this world's reference context with explicit bounds.
    #[cfg(test)]
    pub fn encode_payload(
        &self,
        world: &World,
        value: &Value,
        limits: EncodingLimits,
    ) -> Result<Vec<u8>, ProtocolError> {
        let payload = self.payload_type(world)?;
        world
            .value_codec(limits)
            .and_then(|codec| codec.encode(&payload, value))
            .map_err(|error| ProtocolError::new("invalid_event", error.to_string()))
    }
    /// Decodes one payload without publishing or mutating world state.
    #[cfg(test)]
    pub fn decode_payload(
        &self,
        world: &World,
        encoded: &[u8],
        limits: EncodingLimits,
    ) -> Result<Value, ProtocolError> {
        let payload = self.payload_type(world)?;
        world
            .value_codec(limits)
            .and_then(|codec| codec.decode(&payload, encoded))
            .map_err(|error| ProtocolError::new("invalid_event", error.to_string()))
    }
}

impl Host {
    pub fn publish_event(
        &self,
        owner: &[u8],
        request: &Envelope,
    ) -> Result<Envelope, ProtocolError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ProtocolError::new("internal", "state unavailable"))?;
        let session = state
            .sessions
            .get_mut(owner)
            .ok_or_else(|| ProtocolError::new("invalid_session", "session has ended"))?;
        session.accept(request)?;
        session.require(Capability::Execute)?;
        let handle = request
            .world
            .filter(|w| session.worlds.contains(w))
            .ok_or_else(|| {
                ProtocolError::new("world_forbidden", "world context missing or not authorized")
            })?;
        let connection = session.connections.get(&handle).copied();
        let mut fields = protocol::into_tuple(
            self.protocol
                .decode_body(&protocol::publish_event_type(), &request.body)?,
        )?
        .into_iter();
        let source = EventSource::from_value(fields.next().ok_or_else(ProtocolError::malformed)?)?;
        let encoded = protocol::bytes_value(fields.next())?;
        let limit = self
            .config
            .max_event_bytes
            .min(self.config.max_message_bytes / 2);
        if encoded.len() > limit {
            return Err(ProtocolError::new(
                "event_limit",
                "event payload exceeds inline event limit",
            ));
        }
        let world_id = *state
            .worlds
            .get(&handle)
            .ok_or_else(|| ProtocolError::new("world_forbidden", "world not authorized"))?;
        let world = state.store.world(world_id).map_err(core)?;
        let (key, payload) = source.resolve_contract(world)?;
        let current_owner = source.instance_owner(world)?;
        if current_owner.is_none() || current_owner != connection {
            return Err(ProtocolError::new(
                "not_owner",
                "only the current implementation owner may publish",
            ));
        }
        match (source.target, source.entity) {
            (0, Some(local)) => {
                let address = world
                    .behaviour_reference(
                        crate::network::operations::entity(world, local)?,
                        &source.concrete,
                    )
                    .map_err(core)?;
                world.admit_behaviour(&address).map_err(core)?;
            }
            (1, None) => {
                world
                    .admit_service(&world.service_reference(&source.concrete).map_err(core)?)
                    .map_err(core)?;
            }
            _ => return Err(ProtocolError::malformed()),
        }
        world
            .value_codec(EncodingLimits {
                max_bytes: limit,
                max_items: 32768,
                max_array_len: 4096,
                max_string_bytes: limit,
                ..Default::default()
            })
            .and_then(|codec| codec.decode(&payload, &encoded))
            .map_err(|error| ProtocolError::new("invalid_event", error.to_string()))?;
        let reply = frame(
            &self.protocol,
            Kind::Reply,
            request.id,
            handle,
            request.operation,
            &types(vec![]),
            &tuple(vec![]),
        )?;
        state.subscriptions.publish_event(handle, &key, &encoded);
        state.flush_subscriptions();
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorldStore;
    use framework_schema::{SchemaSource, compile_packages};

    #[test]
    fn event_metadata_requires_exact_schemas_and_bounds_payloads_in_world_context() {
        let packages = compile_packages(&[SchemaSource {
            name: "source.framework",
            text: "package test:source@1.0.0; interface base { changed: event<entity-ref>; } behaviour device implements base;",
        }]).unwrap();
        let mut store = WorldStore::new().unwrap();
        let local = store.create_world().unwrap();
        let foreign = store.create_world().unwrap();
        let foreign_entity = store.world_mut(foreign).unwrap().create_entity().unwrap();
        let world = store.world_mut(local).unwrap();
        world.install_packages(&packages).unwrap();
        let entity = world.create_entity().unwrap();
        let fingerprint = packages.packages()[0].fingerprint();
        let source = EventSource {
            target: 0,
            entity: Some(entity.id().to_u64()),
            concrete: "test:source@1.0.0/device".into(),
            fingerprint: fingerprint.into(),
            contract: "test:source@1.0.0/base".into(),
            contract_fingerprint: fingerprint.into(),
            event: "changed".into(),
        };
        let protocol = Protocol::new(4096).unwrap();
        let encoded = protocol
            .encode_body(&protocol::event_source_type(), &source.value())
            .unwrap();
        let decoded = EventSource::decode(&protocol, &encoded).unwrap();
        assert_eq!(decoded.value(), source.value());
        let limits = EncodingLimits::default();
        let value = Value::EntityRef(entity);
        let encoded = source.encode_payload(world, &value, limits).unwrap();
        assert_eq!(
            source.decode_payload(world, &encoded, limits).unwrap(),
            value
        );
        assert!(
            source
                .encode_payload(world, &Value::EntityRef(foreign_entity), limits)
                .is_err()
        );
        assert!(
            source
                .decode_payload(
                    world,
                    &encoded,
                    EncodingLimits {
                        max_bytes: 0,
                        ..limits
                    }
                )
                .is_err()
        );
        let mut wrong = source.clone();
        wrong.contract_fingerprint = "incorrect".into();
        assert_eq!(
            wrong.payload_type(world).unwrap_err().code,
            "fingerprint_mismatch"
        );
        wrong = source.clone();
        wrong.target = 1;
        assert_eq!(wrong.payload_type(world).unwrap_err().code, "bad_target");
    }
}
