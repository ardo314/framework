use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::{BehaviourRef, BlobRef, EntityHandle, ServiceRef};

/// Dynamic application values, independent of generated Rust structs and encoding.
/// Numeric widths and named identities are explicit; no coercion is performed.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Boolean scalar.
    Bool(bool),
    /// Unsigned 8-bit scalar.
    U8(u8),
    /// Unsigned 16-bit scalar.
    U16(u16),
    /// Unsigned 32-bit scalar.
    U32(u32),
    /// Unsigned 64-bit scalar.
    U64(u64),
    /// Signed 8-bit scalar.
    S8(i8),
    /// Signed 16-bit scalar.
    S16(i16),
    /// Signed 32-bit scalar.
    S32(i32),
    /// Signed 64-bit scalar.
    S64(i64),
    /// IEEE 32-bit scalar, including non-finite values.
    F32(f32),
    /// IEEE 64-bit scalar, including non-finite values.
    F64(f64),
    /// Unicode scalar value.
    Char(char),
    /// Owned UTF-8 string.
    String(String),
    /// Exact named fields. Duplicate keys are unrepresentable in this map.
    Record(BTreeMap<String, Value>),
    /// Enum case name.
    Enum(String),
    /// Set of enabled flag names.
    Flags(BTreeSet<String>),
    /// Variant case and optional payload.
    Variant {
        case: String,
        payload: Option<Box<Value>>,
    },
    /// Homogeneous sequence, checked against its schema element type.
    List(Vec<Value>),
    /// Packed ordinary `list<u8>` content; distinct from durable blob references.
    Bytes(Vec<u8>),
    /// Ordered heterogeneous product.
    Tuple(Vec<Value>),
    /// Optional payload.
    Option(Option<Box<Value>>),
    /// Success/error arm, each with optional payload for unit results.
    Result(Result<Option<Box<Value>>, Option<Box<Value>>>),
    /// Nominally typed value. Aliases retain their own wrapper and identity.
    Named {
        type_id: Arc<str>,
        value: Box<Value>,
    },
    /// Non-resolving world-bound entity address.
    EntityRef(EntityHandle),
    /// Non-resolving concrete behaviour address.
    BehaviourRef(BehaviourRef),
    /// Non-resolving concrete service address.
    ServiceRef(ServiceRef),
    /// Non-resolving opaque durable content reference, not inline binary content.
    Blob(BlobRef),
}

impl Value {
    /// Wraps a value with its exact nominal identity without validating it.
    /// Validation occurs before a world accepts a component replacement.
    pub fn named(type_id: impl Into<Arc<str>>, value: Self) -> Self {
        Self::Named {
            type_id: type_id.into(),
            value: Box::new(value),
        }
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Bool(_) => "bool",
            Self::U8(_) => "u8",
            Self::U16(_) => "u16",
            Self::U32(_) => "u32",
            Self::U64(_) => "u64",
            Self::S8(_) => "s8",
            Self::S16(_) => "s16",
            Self::S32(_) => "s32",
            Self::S64(_) => "s64",
            Self::F32(_) => "f32",
            Self::F64(_) => "f64",
            Self::Char(_) => "char",
            Self::String(_) => "string",
            Self::Record(_) => "record",
            Self::Enum(_) => "enum",
            Self::Flags(_) => "flags",
            Self::Variant { .. } => "variant",
            Self::List(_) => "list",
            Self::Bytes(_) => "list<u8>",
            Self::Tuple(_) => "tuple",
            Self::Option(_) => "option",
            Self::Result(_) => "result",
            Self::Named { .. } => "named",
            Self::EntityRef(_) => "entity-ref",
            Self::BehaviourRef(_) => "behaviour-ref",
            Self::ServiceRef(_) => "service-ref",
            Self::Blob(_) => "blob",
        }
    }
}
