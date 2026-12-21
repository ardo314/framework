//! Protocol v1 envelopes and bounded metadata encoding. Application values remain opaque bytes.

use crate::{EncodingLimits, Value, WorldId, WorldStore};
use framework_schema::ValueType;
use std::fmt;

/// Current envelope version, distinct from schema versions and value profiles.
pub const VERSION: u16 = 1;
/// The application value profile implemented by this protocol slice.
pub const VALUE_PROFILE: &str = "framework-value-cbor-v1";
/// Negotiated optional transport for finite Invoke/Dispatch bodies.
pub const BULK_PROFILE: &str = "framework-value-cbor-v1+http-v1";
pub const BULK_BIT: u16 = 0x8000;

/// Message direction/purpose. IDs are correlated within each authenticated session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Request = 0,
    Reply = 1,
    Error = 2,
    Notification = 3,
}

/// One versioned message. Debug intentionally omits bodies, which may contain credentials.
#[derive(Clone)]
pub struct Envelope {
    pub version: u16,
    pub kind: Kind,
    pub id: u64,
    pub world: Option<u64>,
    pub operation: u16,
    pub body: Vec<u8>,
}
impl fmt::Debug for Envelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Envelope")
            .field("version", &self.version)
            .field("kind", &self.kind)
            .field("id", &self.id)
            .field("world", &self.world)
            .field("operation", &self.operation)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// Protocol failures have stable machine codes; application domain results are separate.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ProtocolError {
    pub code: &'static str,
    pub message: String,
}
impl ProtocolError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub(crate) fn malformed() -> Self {
        Self::new("bad_message", "invalid binary protocol message")
    }
}

/// Reuses the core's bounded CBOR implementation for envelope/metadata tuples.
#[derive(Debug)]
pub struct Protocol {
    store: WorldStore,
    world: WorldId,
    limits: EncodingLimits,
    frame_limit: usize,
}
impl Protocol {
    /// Constructs an isolated metadata context, never an application world.
    pub fn new(max_bytes: usize) -> Result<Self, ProtocolError> {
        Self::with_body_limit(max_bytes, max_bytes)
    }
    /// Keeps inline message bodies bounded independently of finite HTTP bodies.
    pub fn with_body_limit(frame_limit: usize, max_bytes: usize) -> Result<Self, ProtocolError> {
        let mut store = WorldStore::new()
            .map_err(|_| ProtocolError::new("internal", "metadata context unavailable"))?;
        let world = store
            .create_world()
            .map_err(|_| ProtocolError::new("internal", "metadata context unavailable"))?;
        Ok(Self {
            store,
            world,
            frame_limit,
            limits: EncodingLimits {
                max_bytes,
                max_depth: 32,
                max_items: 32_768,
                max_array_len: 4096,
                max_string_bytes: max_bytes.min(256 * 1024),
            },
        })
    }
    pub fn encode_body(&self, ty: &ValueType, value: &Value) -> Result<Vec<u8>, ProtocolError> {
        self.store
            .world(self.world)
            .map_err(|_| ProtocolError::malformed())?
            .value_codec(self.limits)
            .map_err(|_| ProtocolError::malformed())?
            .encode(ty, value)
            .map_err(|_| {
                ProtocolError::new("message_limit", "invalid or oversized outgoing metadata")
            })
    }
    pub fn decode_body(&self, ty: &ValueType, bytes: &[u8]) -> Result<Value, ProtocolError> {
        self.store
            .world(self.world)
            .map_err(|_| ProtocolError::malformed())?
            .value_codec(self.limits)
            .map_err(|_| ProtocolError::malformed())?
            .decode(ty, bytes)
            .map_err(|_| ProtocolError::malformed())
    }
    pub fn encode(&self, envelope: &Envelope) -> Result<Vec<u8>, ProtocolError> {
        if envelope.body.len() > self.frame_limit {
            return Err(ProtocolError::new(
                "message_limit",
                "body requires HTTP transfer",
            ));
        }
        let encoded = self.encode_body(
            &envelope_type(),
            &tuple(vec![
                Value::U16(envelope.version),
                Value::U8(envelope.kind as u8),
                Value::U64(envelope.id),
                optional(envelope.world.map(Value::U64)),
                Value::U16(envelope.operation),
                Value::Bytes(envelope.body.clone()),
            ]),
        )?;
        if encoded.len() > self.frame_limit {
            return Err(ProtocolError::new(
                "message_limit",
                "frame exceeds configured limit",
            ));
        }
        Ok(encoded)
    }
    pub fn decode(&self, bytes: &[u8]) -> Result<Envelope, ProtocolError> {
        if bytes.len() > self.frame_limit {
            return Err(ProtocolError::malformed());
        }
        let values = into_tuple(self.decode_body(&envelope_type(), bytes)?)?;
        let mut values = values.into_iter();
        let version = u16_value(values.next())?;
        let kind = match u8_value(values.next())? {
            0 => Kind::Request,
            1 => Kind::Reply,
            2 => Kind::Error,
            3 => Kind::Notification,
            _ => return Err(ProtocolError::malformed()),
        };
        let id = u64_value(values.next())?;
        let world = match values.next() {
            Some(Value::Option(value)) => value.map(|v| u64_value(Some(*v))).transpose()?,
            _ => return Err(ProtocolError::malformed()),
        };
        let operation = u16_value(values.next())?;
        let body = bytes_value(values.next())?;
        Ok(Envelope {
            version,
            kind,
            id,
            world,
            operation,
            body,
        })
    }
    /// Builds a request using a metadata descriptor; no application payload is decoded here.
    #[cfg(test)]
    pub fn request(
        &self,
        id: u64,
        world: Option<u64>,
        operation: u16,
        ty: &ValueType,
        value: &Value,
    ) -> Result<Envelope, ProtocolError> {
        Ok(Envelope {
            version: VERSION,
            kind: Kind::Request,
            id,
            world,
            operation,
            body: self.encode_body(ty, value)?,
        })
    }
    pub(crate) fn error(
        &self,
        request: &Envelope,
        error: ProtocolError,
    ) -> Result<Envelope, ProtocolError> {
        let mut message = error.message;
        // Bound errors without splitting a UTF-8 scalar or including credentials.
        if message.len() > 1024 {
            let mut end = 1024;
            while !message.is_char_boundary(end) {
                end -= 1;
            }
            message.truncate(end);
        }
        Ok(Envelope {
            version: VERSION,
            kind: Kind::Error,
            id: request.id,
            world: request.world,
            operation: request.operation,
            body: self.encode_body(
                &types(vec![text(), text()]),
                &tuple(vec![
                    Value::String(error.code.into()),
                    Value::String(message),
                ]),
            )?,
        })
    }
}

fn envelope_type() -> ValueType {
    types(vec![
        primitive("u16"),
        primitive("u8"),
        primitive("u64"),
        ValueType::Option(Box::new(primitive("u64"))),
        primitive("u16"),
        bytes(),
    ])
}
pub fn primitive(name: &str) -> ValueType {
    ValueType::Primitive(name.into())
}
pub fn text() -> ValueType {
    primitive("string")
}
pub fn bytes() -> ValueType {
    list(primitive("u8"))
}
pub fn list(value: ValueType) -> ValueType {
    ValueType::List(Box::new(value))
}
pub fn types(values: Vec<ValueType>) -> ValueType {
    ValueType::Tuple(values)
}
pub fn tuple(values: Vec<Value>) -> Value {
    Value::Tuple(values)
}
pub fn optional(value: Option<Value>) -> Value {
    Value::Option(value.map(Box::new))
}
pub fn option_type(value: ValueType) -> ValueType {
    ValueType::Option(Box::new(value))
}
/// A structural filter: all/any/none presence predicates and optional local entity IDs.
pub fn filter_type() -> ValueType {
    let predicates = list(types(vec![primitive("u8"), text()]));
    types(vec![
        predicates.clone(),
        predicates.clone(),
        predicates,
        option_type(list(primitive("u64"))),
    ])
}
/// Structural query metadata: filter, fingerprinted projection columns and directed paths.
pub fn query_type() -> ValueType {
    types(vec![
        filter_type(),
        list(types(vec![text(), text()])),
        list(types(vec![
            list(types(vec![text(), primitive("bool")])),
            filter_type(),
        ])),
    ])
}
/// Encoded structural rows: entity identity and optional component bytes in column order.
pub fn query_rows_type() -> ValueType {
    list(types(vec![primitive("u64"), list(option_type(bytes()))]))
}
/// Exact projection columns and structural query rows.
pub fn query_result_type() -> ValueType {
    types(vec![list(types(vec![text(), text()])), query_rows_type()])
}
/// Behaviour availability, service/system availability and cooperative lifecycle reports.
pub fn instances_type() -> ValueType {
    types(vec![
        list(types(vec![primitive("u64"), text(), primitive("u8")])),
        list(types(vec![text(), primitive("u8")])),
        list(types(vec![text(), primitive("u8")])),
        list(types(vec![primitive("u8"), text()])),
    ])
}
/// A subscription identity, initial sequence zero, and its consistent snapshot.
pub fn subscription_snapshot_type(snapshot: ValueType) -> ValueType {
    types(vec![primitive("u64"), primitive("u64"), snapshot])
}
/// Subscription identity/sequence, added rows, removed identities and updated rows.
pub fn query_changed_type() -> ValueType {
    types(vec![
        primitive("u64"),
        primitive("u64"),
        query_rows_type(),
        list(primitive("u64")),
        query_rows_type(),
    ])
}
/// Terminal subscription identity/sequence, recovery code and diagnostic cause.
pub fn subscription_ended_type() -> ValueType {
    types(vec![primitive("u64"), primitive("u64"), text(), text()])
}
pub fn into_tuple(value: Value) -> Result<Vec<Value>, ProtocolError> {
    match value {
        Value::Tuple(v) => Ok(v),
        _ => Err(ProtocolError::malformed()),
    }
}
/// Invocation metadata: target kind, optional entity, concrete type, fingerprint,
/// method, encoded parameter tuple, and a relative deadline in milliseconds.
pub fn invocation_type() -> ValueType {
    types(vec![
        primitive("u8"),
        option_type(primitive("u64")),
        text(),
        text(),
        text(),
        bytes(),
        primitive("u32"),
    ])
}
/// Concrete instance, exact concrete/contract fingerprints and typed event member.
pub fn event_source_type() -> ValueType {
    types(vec![
        primitive("u8"),
        option_type(primitive("u64")),
        text(),
        text(),
        text(),
        text(),
        text(),
    ])
}
/// Source metadata and one small schema-directed payload value.
pub fn publish_event_type() -> ValueType {
    types(vec![event_source_type(), bytes()])
}
/// Subscription identity, consecutive sequence and encoded event payload.
pub fn event_notification_type() -> ValueType {
    subscription_snapshot_type(bytes())
}
/// Server dispatch identity, producer role (caller 0 / callee 1), and producer-local handle.
pub fn stream_key_type() -> ValueType {
    types(vec![primitive("u64"), primitive("u8"), primitive("u64")])
}
pub fn stream_scope_type() -> ValueType {
    types(vec![primitive("u64"), primitive("u64"), primitive("u8")])
}
pub fn stream_open_type() -> ValueType {
    types(vec![
        stream_key_type(),
        primitive("u8"),
        primitive("u32"),
        primitive("u16"),
    ])
}
pub fn stream_credit_type() -> ValueType {
    types(vec![stream_key_type(), primitive("u64")])
}
pub fn stream_item_type() -> ValueType {
    types(vec![stream_key_type(), primitive("u64"), bytes()])
}
pub fn stream_end_type() -> ValueType {
    types(vec![
        stream_key_type(),
        primitive("u64"),
        option_type(text()),
    ])
}
pub fn stream_scope_end_type() -> ValueType {
    types(vec![primitive("u64"), primitive("u8"), text()])
}
pub fn into_list(value: Value) -> Result<Vec<Value>, ProtocolError> {
    match value {
        Value::List(v) => Ok(v),
        Value::Bytes(v) => Ok(v.into_iter().map(Value::U8).collect()),
        _ => Err(ProtocolError::malformed()),
    }
}
pub fn u64_value(value: Option<Value>) -> Result<u64, ProtocolError> {
    match value {
        Some(Value::U64(v)) => Ok(v),
        _ => Err(ProtocolError::malformed()),
    }
}
pub fn u16_value(value: Option<Value>) -> Result<u16, ProtocolError> {
    match value {
        Some(Value::U16(v)) => Ok(v),
        _ => Err(ProtocolError::malformed()),
    }
}
pub fn u8_value(value: Option<Value>) -> Result<u8, ProtocolError> {
    match value {
        Some(Value::U8(v)) => Ok(v),
        _ => Err(ProtocolError::malformed()),
    }
}
pub fn text_value(value: Option<Value>) -> Result<String, ProtocolError> {
    match value {
        Some(Value::String(v)) => Ok(v),
        _ => Err(ProtocolError::malformed()),
    }
}
pub fn bytes_value(value: Option<Value>) -> Result<Vec<u8>, ProtocolError> {
    match value {
        Some(Value::Bytes(v)) => Ok(v),
        _ => Err(ProtocolError::malformed()),
    }
}

/// Operation numbers for the implemented protocol. Reserved numbers are rejected.
pub mod op {
    pub const HELLO: u16 = 0;
    pub const WORLDS: u16 = 1;
    pub const SCHEMAS: u16 = 2;
    pub const INSTALL: u16 = 3;
    pub const CREATE_ENTITY: u16 = 4;
    pub const DELETE_ENTITY: u16 = 5;
    pub const GET_COMPONENT: u16 = 6;
    pub const SET_COMPONENT: u16 = 7;
    pub const REMOVE_COMPONENT: u16 = 8;
    pub const QUERY: u16 = 9;
    pub const ATTACH_BEHAVIOUR: u16 = 10;
    pub const DETACH_BEHAVIOUR: u16 = 11;
    pub const DECLARE_SINGLETON: u16 = 12;
    pub const REMOVE_SINGLETON: u16 = 13;
    pub const REGISTER: u16 = 14;
    pub const UNREGISTER: u16 = 15;
    pub const LIFECYCLE: u16 = 16;
    pub const REPORT_LIFECYCLE: u16 = 17;
    pub const RELATIONSHIP: u16 = 18;
    pub const INSTANCES: u16 = 19;
    pub const INVOKE: u16 = 20;
    pub const CANCEL_CALL: u16 = 21;
    pub const DISPATCH: u16 = 22;
    pub const SUBSCRIBE_QUERY: u16 = 23;
    pub const SUBSCRIBE_INSTANCES: u16 = 24;
    pub const UNSUBSCRIBE: u16 = 25;
    pub const SUBSCRIBE_EVENT: u16 = 26;
    pub const PUBLISH_EVENT: u16 = 27;
    pub const STREAM_CREDIT: u16 = 28;
    pub const STREAM_ITEM: u16 = 29;
    pub const STREAM_END: u16 = 30;
    pub const STREAM_FINISH: u16 = 31;
    pub const STREAM_CANCEL: u16 = 32;
    pub const SCHEMA_SOURCES: u16 = 33;
    pub const REGISTER_CHECKED: u16 = 34;
    pub const GET_OR_CREATE_ENTITY: u16 = 35;
    pub const ENSURE_SCHEMAS: u16 = 36;
    pub const BROWSE: u16 = 37;
    pub const SUBSCRIBE_BROWSE: u16 = 38;
    pub const BROWSE_CHANGED: u16 = 112;
    pub const STREAM_SCOPE: u16 = 106;
    pub const STREAM_OPEN: u16 = 107;
    pub const STREAM_CREDITED: u16 = 108;
    pub const STREAM_DATA: u16 = 109;
    pub const STREAM_EOF: u16 = 110;
    pub const STREAM_SCOPE_END: u16 = 111;
    pub const APPLICATION_EVENT: u16 = 105;
    pub const QUERY_CHANGED: u16 = 102;
    pub const INSTANCES_CHANGED: u16 = 103;
    pub const SUBSCRIPTION_ENDED: u16 = 104;
    pub const LIFECYCLE_CHANGED: u16 = 100;
    pub const CANCEL_DISPATCH: u16 = 101;
}
