//! Native client wire implementation; no runtime or compiler dependencies.
mod bulk;
mod contracts;
mod method_schema;
mod peer;
pub mod protocol;
mod task;
use crate::Value;
pub use method_schema::MethodSchema;
pub use peer::{
    Cancellation, IncomingCall, Peer, PeerConfig, PeerError, PeerEvent, RequestHandle, StreamError,
    StreamReceiver, StreamScope, StreamSender,
};
use protocol::{Envelope, Protocol, ProtocolError, tuple};
use std::time::Duration;
/// Negotiated coarse permissions, checked on every operation by the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Capability {
    Read = 0,
    Write = 1,
    InstallSchema = 2,
    Execute = 3,
    Lifecycle = 4,
    /// Call existing native implementations; this does not permit registration.
    Invoke = 5,
}
impl Capability {
    pub(crate) fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Read),
            1 => Some(Self::Write),
            2 => Some(Self::InstallSchema),
            3 => Some(Self::Execute),
            4 => Some(Self::Lifecycle),
            5 => Some(Self::Invoke),
            _ => None,
        }
    }
}
pub(crate) fn valid_token(token: &str) -> bool {
    (32..=512).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic())
}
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
    pub fn payload_type(
        &self,
        world: &crate::data::SchemaContext,
    ) -> Result<crate::schema::ValueType, ProtocolError> {
        let (_, payload) = contracts::event(world, &self.concrete, &self.contract, &self.event)?;
        Ok(payload.clone())
    }
    pub fn encode_payload(
        &self,
        world: &crate::data::SchemaContext,
        value: &Value,
        limits: crate::EncodingLimits,
    ) -> Result<Vec<u8>, ProtocolError> {
        world
            .value_codec(limits)
            .and_then(|codec| {
                codec.encode(
                    &self
                        .payload_type(world)
                        .map_err(|e| crate::EncodingError::Unsupported(e.to_string()))?,
                    value,
                )
            })
            .map_err(|e| ProtocolError::new("invalid_event", e.to_string()))
    }
    pub fn decode_payload(
        &self,
        world: &crate::data::SchemaContext,
        bytes: &[u8],
        limits: crate::EncodingLimits,
    ) -> Result<Value, ProtocolError> {
        world
            .value_codec(limits)
            .and_then(|codec| {
                codec.decode(
                    &self
                        .payload_type(world)
                        .map_err(|e| crate::EncodingError::Unsupported(e.to_string()))?,
                    bytes,
                )
            })
            .map_err(|e| ProtocolError::new("invalid_event", e.to_string()))
    }
}

pub(crate) fn core(error: crate::MetadataError) -> protocol::ProtocolError {
    protocol::ProtocolError::new("schema_error", error.to_string())
}
