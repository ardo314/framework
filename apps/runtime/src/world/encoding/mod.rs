#![doc = include_str!("../../../../../docs/value-encoding.md")]

mod cbor;
mod decode;
mod encode;

use super::World;
use crate::{ComponentType, Error, Value, ValueError, WorldLimits, validate};
use framework_schema::{Member, MemberKind, ValueType};

/// Resource bounds for the restricted framework-value-cbor-v1 profile.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EncodingLimits {
    /// Maximum encoded input/output length; default 16 MiB.
    pub max_bytes: usize,
    /// Maximum schema/value nesting depth, root zero; default 64, hard ceiling 128.
    pub max_depth: usize,
    /// Maximum CBOR items, including container headers and discriminants; default 1M.
    pub max_items: usize,
    /// Maximum array length; default 100,000. Packed bytes use max_bytes instead.
    pub max_array_len: usize,
    /// Maximum UTF-8 bytes in one text string; default 1 MiB.
    pub max_string_bytes: usize,
}

impl Default for EncodingLimits {
    fn default() -> Self {
        Self {
            max_bytes: 16 * 1024 * 1024,
            max_depth: 64,
            max_items: 1_000_000,
            max_array_len: 100_000,
            max_string_bytes: 1024 * 1024,
        }
    }
}

/// Typed failures from schema-value encoding; independent of protocol/domain errors.
#[derive(Debug, thiserror::Error)]
pub enum EncodingError {
    /// A world-bound type/handle failed normal validation.
    #[error(transparent)]
    World(#[from] Error),
    /// The value does not conform to the selected schema.
    #[error(transparent)]
    Value(#[from] ValueError),
    /// Input is malformed or outside the deliberately restricted CBOR profile.
    #[error("invalid encoded value at byte {offset}: {reason}")]
    Malformed { offset: usize, reason: &'static str },
    /// A configured resource bound was exceeded before allocation/publication.
    #[error("encoding {resource} exceeds limit {limit}")]
    Limit {
        resource: &'static str,
        limit: usize,
    },
    /// A supplied type is not an installed, encodable schema value type.
    #[error("unsupported schema value: {0}")]
    Unsupported(String),
}

pub(super) fn bound(
    actual: usize,
    limit: usize,
    resource: &'static str,
) -> Result<(), EncodingError> {
    if actual > limit {
        return Err(EncodingError::Limit { resource, limit });
    }
    Ok(())
}

pub(super) fn fields(members: &[Member]) -> impl Iterator<Item = (&str, &ValueType)> + Clone {
    members.iter().filter_map(|m| match &m.definition {
        MemberKind::Field { value } => Some((m.name.as_str(), value)),
        _ => None,
    })
}

/// A borrowed world schema/reference context. It encodes values, not envelopes.
/// No world identity is embedded; decoding binds references to this explicit world.
#[derive(Debug)]
pub struct ValueCodec<'a> {
    world: &'a World,
    limits: EncodingLimits,
}

impl World {
    /// Borrows a schema-value codec with explicit resource limits.
    ///
    /// # Errors
    /// Rejects configured depths above the hard recursion ceiling of 128.
    pub fn value_codec(&self, limits: EncodingLimits) -> Result<ValueCodec<'_>, EncodingError> {
        bound(limits.max_depth, 128, "configured depth")?;
        Ok(ValueCodec {
            world: self,
            limits,
        })
    }
}

impl ValueCodec<'_> {
    /// Encodes a schema value with exact installed nominal types and reference contracts.
    ///
    /// # Errors
    /// Rejects schema/value mismatches, foreign references, streams and limit overflow.
    pub fn encode(&self, ty: &ValueType, value: &Value) -> Result<Vec<u8>, EncodingError> {
        validate::value(
            &self.world.schemas,
            self.world.id,
            ty,
            value,
            WorldLimits {
                max_value_depth: self.limits.max_depth,
            },
        )?;
        let mut encoder = encode::Encoder::new(self.world, self.limits);
        encoder.ty(ty, value, 0)?;
        Ok(encoder.finish())
    }

    /// Decodes exactly one value, binding references without resolving their existence.
    /// It does not write components or otherwise mutate the world.
    ///
    /// # Errors
    /// Rejects malformed/non-profile encodings, limits, schema errors and trailing bytes.
    pub fn decode(&self, ty: &ValueType, bytes: &[u8]) -> Result<Value, EncodingError> {
        let mut decoder = decode::Decoder::new(self.world, self.limits, bytes)?;
        let value = decoder.ty(ty, 0)?;
        decoder.finish()?;
        validate::value(
            &self.world.schemas,
            self.world.id,
            ty,
            &value,
            WorldLimits {
                max_value_depth: self.limits.max_depth,
            },
        )?;
        Ok(value)
    }

    /// Encodes a component record in installed schema field order.
    ///
    /// # Errors
    /// Rejects invalid type handles, values and configured limit overflow.
    pub fn encode_component(
        &self,
        component: &ComponentType,
        value: &Value,
    ) -> Result<Vec<u8>, EncodingError> {
        let declaration = self.world.check_type(component)?;
        validate::component(
            &self.world.schemas,
            self.world.id,
            &declaration.members,
            value,
            WorldLimits {
                max_value_depth: self.limits.max_depth,
            },
        )?;
        let mut encoder = encode::Encoder::new(self.world, self.limits);
        encoder.record(fields(&declaration.members), value, 0)?;
        Ok(encoder.finish())
    }

    /// Decodes a whole component record without publishing it into world state.
    ///
    /// # Errors
    /// Rejects invalid type handles, malformed values, limits and trailing bytes.
    pub fn decode_component(
        &self,
        component: &ComponentType,
        bytes: &[u8],
    ) -> Result<Value, EncodingError> {
        let declaration = self.world.check_type(component)?;
        let mut decoder = decode::Decoder::new(self.world, self.limits, bytes)?;
        let value = decoder.record(fields(&declaration.members), 0)?;
        decoder.finish()?;
        validate::component(
            &self.world.schemas,
            self.world.id,
            &declaration.members,
            &value,
            WorldLimits {
                max_value_depth: self.limits.max_depth,
            },
        )?;
        Ok(value)
    }
}

/// One transient handle occurrence and its exact schema element type.
#[derive(Debug, Clone)]
pub struct StreamValue {
    pub id: u64,
    pub element: ValueType,
}
/// A decoded call value and stream declarations requiring transport ownership validation.
#[derive(Debug)]
pub struct CallValue {
    #[cfg(test)]
    pub value: Value,
    pub streams: Vec<StreamValue>,
}
/// Explicit transient call profile. Stream nodes use nonzero U64 handles, never stored values.
/// Handle lifetime, uniqueness, roles and world/session ownership belong to the transport.
#[derive(Debug)]
pub struct CallValueCodec<'a> {
    stream_limit: usize,
    world: &'a World,
    limits: EncodingLimits,
}
impl World {
    /// Borrows a transient call codec; ordinary value/component codecs still reject streams.
    pub fn call_value_codec(
        &self,
        limits: EncodingLimits,
    ) -> Result<CallValueCodec<'_>, EncodingError> {
        bound(limits.max_depth, 128, "configured depth")?;
        Ok(CallValueCodec {
            stream_limit: limits.max_array_len,
            world: self,
            limits,
        })
    }
}
impl CallValueCodec<'_> {
    /// Independently bounds handle declarations before cloning their element schemas.
    pub fn with_stream_limit(mut self, limit: usize) -> Self {
        self.stream_limit = limit;
        self
    }

    /// Encodes transient handles only at schema stream nodes; all other validation is unchanged.
    #[cfg(test)]
    pub fn encode(&self, ty: &ValueType, value: &Value) -> Result<Vec<u8>, EncodingError> {
        validate::call_value(
            &self.world.schemas,
            self.world.id,
            ty,
            value,
            WorldLimits {
                max_value_depth: self.limits.max_depth,
            },
        )?;
        let mut encoder = encode::Encoder::new(self.world, self.limits);
        encoder.streams = true;
        encoder.ty(ty, value, 0)?;
        Ok(encoder.finish())
    }
    /// Decodes a value and enumerates introduced handles through arbitrary containers/aliases.
    /// The caller must validate/register every returned handle before accepting the value.
    pub fn decode(&self, ty: &ValueType, bytes: &[u8]) -> Result<CallValue, EncodingError> {
        self.decode_inner(ty, bytes, false)
    }
    /// Validates encoded call data and discovers handles without copying packed byte payloads.
    /// Container metadata is still bounded by the configured item and nesting limits.
    pub fn inspect(&self, ty: &ValueType, bytes: &[u8]) -> Result<Vec<StreamValue>, EncodingError> {
        self.decode_inner(ty, bytes, true)
            .map(|value| value.streams)
    }
    fn decode_inner(
        &self,
        ty: &ValueType,
        bytes: &[u8],
        inspect_bytes: bool,
    ) -> Result<CallValue, EncodingError> {
        let mut decoder = decode::Decoder::new(self.world, self.limits, bytes)?;
        decoder.inspect_bytes = inspect_bytes;
        decoder.streams = Some(Vec::new());
        decoder.stream_limit = self.stream_limit;
        let value = decoder.ty(ty, 0)?;
        let streams = decoder.streams.take().unwrap_or_default();
        decoder.finish()?;
        validate::call_value(
            &self.world.schemas,
            self.world.id,
            ty,
            &value,
            WorldLimits {
                max_value_depth: self.limits.max_depth,
            },
        )?;
        Ok(CallValue {
            #[cfg(test)]
            value,
            streams,
        })
    }
}
