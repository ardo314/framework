use super::{EncodingError, EncodingLimits, bound, cbor::Writer};
use crate::{Value, World};
use framework_schema::{MemberKind, ValueType};

pub(super) struct Encoder<'a> {
    pub streams: bool,
    world: &'a World,
    limits: EncodingLimits,
    writer: Writer,
}

impl<'a> Encoder<'a> {
    pub fn new(world: &'a World, limits: EncodingLimits) -> Self {
        Self {
            streams: false,
            world,
            limits,
            writer: Writer::new(limits),
        }
    }
    pub fn finish(self) -> Vec<u8> {
        self.writer.finish()
    }
    fn mismatch() -> EncodingError {
        EncodingError::Unsupported("value does not match schema".into())
    }
    pub fn record<'b>(
        &mut self,
        fields: impl Iterator<Item = (&'b str, &'b ValueType)> + Clone,
        value: &Value,
        depth: usize,
    ) -> Result<(), EncodingError> {
        bound(depth, self.limits.max_depth, "depth")?;
        let Value::Record(values) = value else {
            return Err(Self::mismatch());
        };
        self.writer.array(fields.clone().count())?;
        for (name, ty) in fields {
            self.ty(ty, values.get(name).ok_or_else(Self::mismatch)?, depth + 1)?;
        }
        Ok(())
    }
    fn payload(
        &mut self,
        tag: u64,
        ty: Option<&ValueType>,
        value: Option<&Value>,
        depth: usize,
    ) -> Result<(), EncodingError> {
        self.writer.array(if value.is_some() { 2 } else { 1 })?;
        self.writer.uint(tag)?;
        match (ty, value) {
            (Some(ty), Some(value)) => self.ty(ty, value, depth + 1),
            (None, None) => Ok(()),
            _ => Err(Self::mismatch()),
        }
    }
    fn definition(
        &mut self,
        definition: &MemberKind,
        value: &Value,
        depth: usize,
    ) -> Result<(), EncodingError> {
        bound(depth, self.limits.max_depth, "depth")?;
        match (definition, value) {
            (MemberKind::Alias { value: ty }, value) => self.ty(ty, value, depth),
            (MemberKind::Record { fields }, value) => self.record(
                fields.iter().map(|f| (f.name.as_str(), &f.value)),
                value,
                depth,
            ),
            (MemberKind::Enum { cases }, Value::Enum(case)) => self.writer.uint(
                cases
                    .iter()
                    .position(|c| c == case)
                    .ok_or_else(Self::mismatch)? as u64,
            ),
            (MemberKind::Flags { cases }, Value::Flags(flags)) => {
                self.writer.array(flags.len())?;
                for (index, case) in cases.iter().enumerate() {
                    if flags.contains(case) {
                        self.writer.uint(index as u64)?;
                    }
                }
                Ok(())
            }
            (MemberKind::Variant { cases }, Value::Variant { case, payload }) => {
                let index = cases
                    .iter()
                    .position(|c| c.name == *case)
                    .ok_or_else(Self::mismatch)?;
                self.payload(
                    index as u64,
                    cases[index].payload.as_ref(),
                    payload.as_deref(),
                    depth,
                )
            }
            _ => Err(Self::mismatch()),
        }
    }
    pub fn ty(&mut self, ty: &ValueType, value: &Value, depth: usize) -> Result<(), EncodingError> {
        bound(depth, self.limits.max_depth, "depth")?;
        match (ty, value) {
            (ValueType::Stream(_), Value::U64(id)) if self.streams && *id != 0 => {
                self.writer.uint(*id)
            }

            (ValueType::Named(id), Value::Named { value, .. }) => {
                let definition = self
                    .world
                    .schemas
                    .definition(id)
                    .ok_or_else(|| EncodingError::Unsupported(id.clone()))?;
                self.definition(definition, value, depth + 1)
            }
            (ValueType::List(element), value) if matches!(element.as_ref(), ValueType::Primitive(name) if name == "u8") => {
                match value {
                    Value::Bytes(bytes) => self.writer.bytes(bytes),
                    Value::List(values) => {
                        self.writer.head(2, values.len() as u64)?;
                        for value in values {
                            let Value::U8(byte) = value else {
                                return Err(Self::mismatch());
                            };
                            self.writer.raw(&[*byte])?;
                        }
                        Ok(())
                    }
                    _ => Err(Self::mismatch()),
                }
            }
            (ValueType::List(element), Value::List(values)) => {
                self.writer.array(values.len())?;
                for value in values {
                    self.ty(element, value, depth + 1)?;
                }
                Ok(())
            }
            (ValueType::Tuple(types), Value::Tuple(values)) => {
                self.writer.array(values.len())?;
                for (ty, value) in types.iter().zip(values) {
                    self.ty(ty, value, depth + 1)?;
                }
                Ok(())
            }
            (ValueType::Option(ty), Value::Option(value)) => {
                self.writer.array(usize::from(value.is_some()))?;
                if let Some(value) = value {
                    self.ty(ty, value, depth + 1)?;
                }
                Ok(())
            }
            (ValueType::Result { ok, error }, Value::Result(value)) => match value {
                Ok(value) => self.payload(0, ok.as_deref(), value.as_deref(), depth),
                Err(value) => self.payload(1, error.as_deref(), value.as_deref(), depth),
            },
            (ValueType::BehaviourRef(_), Value::BehaviourRef(address)) => {
                self.writer.array(2)?;
                self.writer.uint(address.entity.id.0)?;
                self.writer.text(address.concrete_type())
            }
            (ValueType::ServiceRef(_), Value::ServiceRef(address)) => {
                self.writer.text(address.concrete_type())
            }
            (ValueType::Primitive(_), value) => match value {
                Value::Bool(v) => self.writer.simple(if *v { 0xf5 } else { 0xf4 }),
                Value::U8(v) => self.writer.uint(u64::from(*v)),
                Value::U16(v) => self.writer.uint(u64::from(*v)),
                Value::U32(v) => self.writer.uint(u64::from(*v)),
                Value::U64(v) => self.writer.uint(*v),
                Value::S8(v) => self.writer.signed(i64::from(*v)),
                Value::S16(v) => self.writer.signed(i64::from(*v)),
                Value::S32(v) => self.writer.signed(i64::from(*v)),
                Value::S64(v) => self.writer.signed(*v),
                Value::F32(v) => {
                    self.writer.simple(0xfa)?;
                    self.writer.raw(
                        &if v.is_nan() {
                            0x7fc0_0000u32
                        } else {
                            v.to_bits()
                        }
                        .to_be_bytes(),
                    )
                }
                Value::F64(v) => {
                    self.writer.simple(0xfb)?;
                    self.writer.raw(
                        &if v.is_nan() {
                            0x7ff8_0000_0000_0000u64
                        } else {
                            v.to_bits()
                        }
                        .to_be_bytes(),
                    )
                }
                Value::Char(v) => self.writer.text(v.encode_utf8(&mut [0; 4])),
                Value::String(v) => self.writer.text(v),
                Value::EntityRef(v) => self.writer.uint(v.id.0),
                Value::Blob(v) => self.writer.bytes(v.key()),
                _ => Err(Self::mismatch()),
            },
            _ => Err(Self::mismatch()),
        }
    }
}
