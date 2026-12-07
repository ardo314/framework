use super::{EncodingError, EncodingLimits, bound, cbor::Reader};
use crate::{BehaviourRef, BlobRef, EntityHandle, EntityId, ServiceRef, Value, World};
use framework_schema::{DeclarationKind, MemberKind, ValueType};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Decoder<'a, 'b> {
    pub streams: Option<Vec<super::StreamValue>>,
    pub stream_limit: usize,
    pub inspect_bytes: bool,
    world: &'a World,
    limits: EncodingLimits,
    reader: Reader<'b>,
}

impl<'a, 'b> Decoder<'a, 'b> {
    pub fn new(
        world: &'a World,
        limits: EncodingLimits,
        bytes: &'b [u8],
    ) -> Result<Self, EncodingError> {
        Ok(Self {
            streams: None,
            stream_limit: limits.max_array_len,
            inspect_bytes: false,
            world,
            limits,
            reader: Reader::new(bytes, limits)?,
        })
    }
    pub fn finish(self) -> Result<(), EncodingError> {
        self.reader.finish()
    }
    fn arity(&mut self, expected: usize) -> Result<(), EncodingError> {
        if self.reader.array()? != expected {
            return Err(self.reader.error("array arity mismatch"));
        }
        Ok(())
    }
    fn index(&mut self, len: usize) -> Result<usize, EncodingError> {
        let index = usize::try_from(self.reader.uint()?)
            .map_err(|_| self.reader.error("index out of range"))?;
        if index >= len {
            return Err(self.reader.error("unknown case index"));
        }
        Ok(index)
    }
    pub fn record<'c>(
        &mut self,
        fields: impl Iterator<Item = (&'c str, &'c ValueType)> + Clone,
        depth: usize,
    ) -> Result<Value, EncodingError> {
        bound(depth, self.limits.max_depth, "depth")?;
        self.arity(fields.clone().count())?;
        let mut values = BTreeMap::new();
        for (name, ty) in fields {
            values.insert(name.into(), self.ty(ty, depth + 1)?);
        }
        Ok(Value::Record(values))
    }
    fn payload(
        &mut self,
        arity: usize,
        ty: Option<&ValueType>,
        depth: usize,
    ) -> Result<Option<Box<Value>>, EncodingError> {
        if arity != if ty.is_some() { 2 } else { 1 } {
            return Err(self.reader.error("payload arity mismatch"));
        }
        ty.map(|ty| self.ty(ty, depth + 1).map(Box::new))
            .transpose()
    }
    fn definition(
        &mut self,
        definition: &MemberKind,
        depth: usize,
    ) -> Result<Value, EncodingError> {
        bound(depth, self.limits.max_depth, "depth")?;
        match definition {
            MemberKind::Alias { value } => self.ty(value, depth),
            MemberKind::Record { fields } => {
                self.record(fields.iter().map(|f| (f.name.as_str(), &f.value)), depth)
            }
            MemberKind::Enum { cases } => {
                let index = self.index(cases.len())?;
                Ok(Value::Enum(cases[index].clone()))
            }
            MemberKind::Flags { cases } => {
                let len = self.reader.array()?;
                let mut flags = BTreeSet::new();
                let mut previous = None;
                for _ in 0..len {
                    let index = self.index(cases.len())?;
                    if previous.is_some_and(|p| p >= index) {
                        return Err(self.reader.error("flags indices must strictly increase"));
                    }
                    previous = Some(index);
                    flags.insert(cases[index].clone());
                }
                Ok(Value::Flags(flags))
            }
            MemberKind::Variant { cases } => {
                let len = self.reader.array()?;
                let index = self.index(cases.len())?;
                let case = &cases[index];
                Ok(Value::Variant {
                    case: case.name.clone(),
                    payload: self.payload(len, case.payload.as_ref(), depth)?,
                })
            }
            _ => Err(EncodingError::Unsupported(
                "not a named value definition".into(),
            )),
        }
    }
    fn entity(&mut self) -> Result<EntityHandle, EncodingError> {
        let id = self.reader.uint()?;
        if id == 0 {
            return Err(self.reader.error("entity ID zero is reserved"));
        }
        Ok(EntityHandle {
            world: self.world.id,
            id: EntityId(id),
        })
    }
    pub fn ty(&mut self, ty: &ValueType, depth: usize) -> Result<Value, EncodingError> {
        bound(depth, self.limits.max_depth, "depth")?;
        match ty {
            ValueType::Named(id) => {
                let definition = self
                    .world
                    .schemas
                    .definition(id)
                    .ok_or_else(|| EncodingError::Unsupported(id.clone()))?;
                Ok(Value::named(
                    id.as_str(),
                    self.definition(definition, depth + 1)?,
                ))
            }
            ValueType::List(element) if matches!(element.as_ref(), ValueType::Primitive(name) if name == "u8") =>
            {
                let bytes = self.reader.bytes()?;
                Ok(Value::Bytes(if self.inspect_bytes {
                    Vec::new()
                } else {
                    bytes.to_vec()
                }))
            }
            ValueType::List(element) => {
                let len = self.reader.array()?;
                let mut values = Vec::new();
                for _ in 0..len {
                    values.push(self.ty(element, depth + 1)?);
                }
                Ok(Value::List(values))
            }
            ValueType::Tuple(types) => {
                self.arity(types.len())?;
                let mut values = Vec::new();
                for ty in types {
                    values.push(self.ty(ty, depth + 1)?);
                }
                Ok(Value::Tuple(values))
            }
            ValueType::Option(ty) => match self.reader.array()? {
                0 => Ok(Value::Option(None)),
                1 => Ok(Value::Option(Some(Box::new(self.ty(ty, depth + 1)?)))),
                _ => Err(self.reader.error("option arity must be zero or one")),
            },
            ValueType::Result { ok, error } => {
                let len = self.reader.array()?;
                match self.index(2)? {
                    0 => Ok(Value::Result(Ok(self.payload(
                        len,
                        ok.as_deref(),
                        depth,
                    )?))),
                    _ => Ok(Value::Result(Err(self.payload(
                        len,
                        error.as_deref(),
                        depth,
                    )?))),
                }
            }
            ValueType::BehaviourRef(_) => {
                self.arity(2)?;
                let entity = self.entity()?;
                let concrete = self
                    .world
                    .schemas
                    .require_kind(self.reader.text()?, DeclarationKind::Behaviour)?;
                Ok(Value::BehaviourRef(BehaviourRef { entity, concrete }))
            }
            ValueType::ServiceRef(_) => {
                let concrete = self
                    .world
                    .schemas
                    .require_kind(self.reader.text()?, DeclarationKind::Service)?;
                Ok(Value::ServiceRef(ServiceRef {
                    world: self.world.id,
                    concrete,
                }))
            }
            ValueType::Stream(element) if self.streams.is_some() => {
                let id = self.reader.uint()?;
                if id == 0 {
                    return Err(self.reader.error("stream handle zero is reserved"));
                }
                if let Some(streams) = &mut self.streams {
                    bound(
                        streams.len().saturating_add(1),
                        self.stream_limit,
                        "stream handles",
                    )?;
                    streams.push(super::StreamValue {
                        id,
                        element: element.as_ref().clone(),
                    });
                }
                Ok(Value::U64(id))
            }
            ValueType::Stream(_) => Err(EncodingError::Unsupported(
                "stream handles use a separate protocol".into(),
            )),
            ValueType::Primitive(name) => self.primitive(name),
        }
    }
    fn primitive(&mut self, name: &str) -> Result<Value, EncodingError> {
        macro_rules! unsigned {
            ($variant:ident, $ty:ty) => {
                Value::$variant(
                    <$ty>::try_from(self.reader.uint()?)
                        .map_err(|_| self.reader.error("integer out of schema range"))?,
                )
            };
        }
        macro_rules! signed {
            ($variant:ident, $ty:ty) => {
                Value::$variant(
                    <$ty>::try_from(self.reader.signed()?)
                        .map_err(|_| self.reader.error("integer out of schema range"))?,
                )
            };
        }
        Ok(match name {
            "bool" => match self.reader.simple()? {
                0xf4 => Value::Bool(false),
                0xf5 => Value::Bool(true),
                _ => return Err(self.reader.error("expected bool")),
            },
            "u8" => unsigned!(U8, u8),
            "u16" => unsigned!(U16, u16),
            "u32" => unsigned!(U32, u32),
            "u64" => Value::U64(self.reader.uint()?),
            "s8" => signed!(S8, i8),
            "s16" => signed!(S16, i16),
            "s32" => signed!(S32, i32),
            "s64" => Value::S64(self.reader.signed()?),
            "f32" => {
                if self.reader.simple()? != 0xfa {
                    return Err(self.reader.error("expected binary32 float"));
                }
                let bits = u32::from_be_bytes(
                    self.reader
                        .raw(4)?
                        .try_into()
                        .map_err(|_| self.reader.error("truncated float"))?,
                );
                let value = f32::from_bits(bits);
                if value.is_nan() && bits != 0x7fc0_0000 {
                    return Err(self.reader.error("noncanonical NaN"));
                }
                Value::F32(value)
            }
            "f64" => {
                if self.reader.simple()? != 0xfb {
                    return Err(self.reader.error("expected binary64 float"));
                }
                let bits = u64::from_be_bytes(
                    self.reader
                        .raw(8)?
                        .try_into()
                        .map_err(|_| self.reader.error("truncated float"))?,
                );
                let value = f64::from_bits(bits);
                if value.is_nan() && bits != 0x7ff8_0000_0000_0000 {
                    return Err(self.reader.error("noncanonical NaN"));
                }
                Value::F64(value)
            }
            "char" => {
                let text = self.reader.text()?;
                let mut chars = text.chars();
                let first = chars
                    .next()
                    .ok_or_else(|| self.reader.error("expected one Unicode scalar"))?;
                if chars.next().is_some() {
                    return Err(self.reader.error("expected one Unicode scalar"));
                }
                Value::Char(first)
            }
            "string" => Value::String(self.reader.text()?.into()),
            "entity-ref" => Value::EntityRef(self.entity()?),
            "blob" => Value::Blob(BlobRef {
                world: self.world.id,
                key: self.reader.bytes()?.into(),
            }),
            _ => return Err(EncodingError::Unsupported(name.into())),
        })
    }
}
