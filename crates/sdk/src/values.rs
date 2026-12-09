//! Explicit conversions for schema-directed values; generic serializers do not choose wire meaning.
use crate::{CallContext, Error, Result, Value, ValueType, binding};
use std::{collections::BTreeMap, marker::PhantomData};

pub trait SdkValue: Sized {
    fn validate_schema(_world: &crate::RemoteWorld) -> Result<()> {
        Ok(())
    }
    fn to_value(&self) -> Value;
    fn from_value(value: Value) -> Result<Self>;
    fn value_type() -> ValueType;
    const UNIT: bool = false;
    fn list_to_value(values: &[Self]) -> Value {
        Value::List(values.iter().map(Self::to_value).collect())
    }
    fn list_from_value(value: Value) -> Result<Vec<Self>> {
        match value {
            Value::List(values) => values.into_iter().map(Self::from_value).collect(),
            Value::Bytes(values) => values
                .into_iter()
                .map(|v| Self::from_value(Value::U8(v)))
                .collect(),
            _ => Err(Error::Value),
        }
    }
}
pub trait Component: SdkValue + binding::SchemaType {}
/// Explicit `tuple<>` payload, distinct from an absent result arm represented by `()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TupleUnit;
impl SdkValue for TupleUnit {
    fn to_value(&self) -> Value {
        Value::Tuple(vec![])
    }
    fn from_value(value: Value) -> Result<Self> {
        <()>::from_value(value)?;
        Ok(Self)
    }
    fn value_type() -> ValueType {
        ValueType::Tuple(vec![])
    }
}
#[derive(Debug)]
pub struct SdkHost;
impl binding::Host for SdkHost {
    type EntityAddress = framework_runtime_core::EntityHandle;
    type BehaviourAddress = framework_runtime_core::BehaviourRef;
    type ServiceAddress = framework_runtime_core::ServiceRef;
    type Blob = framework_runtime_core::BlobRef;
    type Stream<T> = StreamId<T>;
    type Error = Error;
    type BehaviourContext = CallContext;
    type ServiceContext = CallContext;
}
#[derive(Debug)]
pub struct StreamId<T> {
    pub id: u64,
    marker: PhantomData<fn() -> T>,
}
impl<T> StreamId<T> {
    pub fn new(id: u64) -> Result<Self> {
        if id == 0 {
            return Err(Error::Value);
        }
        Ok(Self {
            id,
            marker: PhantomData,
        })
    }
}
impl<T: SdkValue> SdkValue for StreamId<T> {
    fn validate_schema(world: &crate::RemoteWorld) -> Result<()> {
        T::validate_schema(world)
    }
    fn to_value(&self) -> Value {
        Value::U64(self.id)
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::U64(id) => Self::new(id),
            _ => Err(Error::Value),
        }
    }
    fn value_type() -> ValueType {
        ValueType::Stream(Box::new(T::value_type()))
    }
}
macro_rules! scalar {($($ty:ty,$variant:ident,$name:literal);*$(;)?)=>{$(impl SdkValue for $ty{
    fn to_value(&self)->Value{Value::$variant(*self)}
    fn from_value(value:Value)->Result<Self>{match value{Value::$variant(v)=>Ok(v),_=>Err(Error::Value)}}
    fn value_type()->ValueType{ValueType::Primitive($name.into())}
})*}}
scalar!(bool,Bool,"bool";u16,U16,"u16";u32,U32,"u32";u64,U64,"u64";i8,S8,"s8";i16,S16,"s16";i32,S32,"s32";i64,S64,"s64";f32,F32,"f32";f64,F64,"f64";char,Char,"char");
impl SdkValue for u8 {
    fn to_value(&self) -> Value {
        Value::U8(*self)
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::U8(v) => Ok(v),
            _ => Err(Error::Value),
        }
    }
    fn value_type() -> ValueType {
        ValueType::Primitive("u8".into())
    }
    fn list_to_value(values: &[Self]) -> Value {
        Value::Bytes(values.to_vec())
    }
    fn list_from_value(value: Value) -> Result<Vec<Self>> {
        match value {
            Value::Bytes(v) => Ok(v),
            Value::List(v) => v.into_iter().map(Self::from_value).collect(),
            _ => Err(Error::Value),
        }
    }
}
impl SdkValue for String {
    fn to_value(&self) -> Value {
        Value::String(self.clone())
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::String(v) => Ok(v),
            _ => Err(Error::Value),
        }
    }
    fn value_type() -> ValueType {
        ValueType::Primitive("string".into())
    }
}
impl SdkValue for () {
    const UNIT: bool = true;
    fn to_value(&self) -> Value {
        Value::Tuple(vec![])
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Tuple(v) if v.is_empty() => Ok(()),
            _ => Err(Error::Value),
        }
    }
    fn value_type() -> ValueType {
        ValueType::Tuple(vec![])
    }
}
impl<T: SdkValue> SdkValue for Vec<T> {
    fn validate_schema(world: &crate::RemoteWorld) -> Result<()> {
        T::validate_schema(world)
    }
    fn to_value(&self) -> Value {
        T::list_to_value(self)
    }
    fn from_value(value: Value) -> Result<Self> {
        T::list_from_value(value)
    }
    fn value_type() -> ValueType {
        ValueType::List(Box::new(T::value_type()))
    }
}
impl<T: SdkValue> SdkValue for Option<T> {
    fn validate_schema(world: &crate::RemoteWorld) -> Result<()> {
        T::validate_schema(world)
    }
    fn to_value(&self) -> Value {
        Value::Option(self.as_ref().map(|v| Box::new(v.to_value())))
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Option(v) => v.map(|v| T::from_value(*v)).transpose(),
            _ => Err(Error::Value),
        }
    }
    fn value_type() -> ValueType {
        ValueType::Option(Box::new(T::value_type()))
    }
}
impl<T: SdkValue, E: SdkValue> SdkValue for std::result::Result<T, E> {
    fn validate_schema(world: &crate::RemoteWorld) -> Result<()> {
        T::validate_schema(world)?;
        E::validate_schema(world)
    }
    fn to_value(&self) -> Value {
        Value::Result(match self {
            Ok(v) => Ok((!T::UNIT).then(|| Box::new(v.to_value()))),
            Err(v) => Err((!E::UNIT).then(|| Box::new(v.to_value()))),
        })
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Result(Ok(v)) => Ok(Ok(result_payload::<T>(v)?)),
            Value::Result(Err(v)) => Ok(Err(result_payload::<E>(v)?)),
            _ => Err(Error::Value),
        }
    }
    fn value_type() -> ValueType {
        ValueType::Result {
            ok: (!T::UNIT).then(|| Box::new(T::value_type())),
            error: (!E::UNIT).then(|| Box::new(E::value_type())),
        }
    }
}
fn result_payload<T: SdkValue>(value: Option<Box<Value>>) -> Result<T> {
    match (value, T::UNIT) {
        (None, true) => T::from_value(Value::Tuple(vec![])),
        (Some(value), false) => T::from_value(*value),
        _ => Err(Error::Value),
    }
}
macro_rules! tuple {($($name:ident:$index:tt),+)=>{impl<$($name:SdkValue),+>SdkValue for ($($name,)+){
    fn to_value(&self)->Value{Value::Tuple(vec![$(self.$index.to_value()),+])}
    fn from_value(value:Value)->Result<Self>{let mut values=elements(value)?.into_iter();let result=($( $name::from_value(values.next().ok_or(Error::Value)?)?, )+);if values.next().is_some(){return Err(Error::Value)}Ok(result)}
    fn value_type()->ValueType{ValueType::Tuple(vec![$($name::value_type()),+])} fn validate_schema(world:&crate::RemoteWorld)->Result<()>{ $($name::validate_schema(world)?;)+ Ok(()) }
}}}
tuple!(A:0);
tuple!(A:0,B:1);
tuple!(A:0,B:1,C:2);
tuple!(A:0,B:1,C:2,D:3);
tuple!(A:0,B:1,C:2,D:3,E:4);
tuple!(A:0,B:1,C:2,D:3,E:4,F:5);
tuple!(A:0,B:1,C:2,D:3,E:4,F:5,G:6);
tuple!(A:0,B:1,C:2,D:3,E:4,F:5,G:6,H:7);
tuple!(A:0,B:1,C:2,D:3,E:4,F:5,G:6,H:7,I:8);
tuple!(A:0,B:1,C:2,D:3,E:4,F:5,G:6,H:7,I:8,J:9);
tuple!(A:0,B:1,C:2,D:3,E:4,F:5,G:6,H:7,I:8,J:9,K:10);
tuple!(A:0,B:1,C:2,D:3,E:4,F:5,G:6,H:7,I:8,J:9,K:10,L:11);
macro_rules! address {
    ($ty:ty,$variant:ident,$name:literal) => {
        impl SdkValue for $ty {
            fn to_value(&self) -> Value {
                Value::$variant(self.clone())
            }
            fn from_value(value: Value) -> Result<Self> {
                match value {
                    Value::$variant(v) => Ok(v),
                    _ => Err(Error::Value),
                }
            }
            fn value_type() -> ValueType {
                ValueType::Primitive($name.into())
            }
        }
    };
}
address!(framework_runtime_core::BlobRef, Blob, "blob");
impl SdkValue for binding::EntityRef<SdkHost> {
    fn to_value(&self) -> Value {
        Value::EntityRef(*self.address())
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::EntityRef(v) => Ok(Self::new(v)),
            _ => Err(Error::Value),
        }
    }
    fn value_type() -> ValueType {
        ValueType::Primitive("entity-ref".into())
    }
}
impl<T: binding::BehaviourTarget> SdkValue for binding::BehaviourRef<SdkHost, T> {
    fn validate_schema(world: &crate::RemoteWorld) -> Result<()> {
        world.check_type(T::TYPE_ID, T::PACKAGE_FINGERPRINT)
    }
    fn to_value(&self) -> Value {
        Value::BehaviourRef(self.address().clone())
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::BehaviourRef(v) => Ok(Self::new(v)),
            _ => Err(Error::Value),
        }
    }
    fn value_type() -> ValueType {
        ValueType::BehaviourRef(T::TYPE_ID.into())
    }
}
impl<T: binding::ServiceTarget> SdkValue for binding::ServiceRef<SdkHost, T> {
    fn validate_schema(world: &crate::RemoteWorld) -> Result<()> {
        world.check_type(T::TYPE_ID, T::PACKAGE_FINGERPRINT)
    }
    fn to_value(&self) -> Value {
        Value::ServiceRef(self.address().clone())
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::ServiceRef(v) => Ok(Self::new(v)),
            _ => Err(Error::Value),
        }
    }
    fn value_type() -> ValueType {
        ValueType::ServiceRef(T::TYPE_ID.into())
    }
}

pub fn unname(value: Value, id: &str) -> Result<Value> {
    match value {
        Value::Named { type_id, value } if type_id.as_ref() == id => Ok(*value),
        _ => Err(Error::Value),
    }
}
pub fn fields(value: Value) -> Result<BTreeMap<String, Value>> {
    match value {
        Value::Record(fields) => Ok(fields),
        _ => Err(Error::Value),
    }
}
pub fn take<T: SdkValue>(fields: &mut BTreeMap<String, Value>, name: &str) -> Result<T> {
    T::from_value(fields.remove(name).ok_or(Error::Value)?)
}
pub fn finish(fields: BTreeMap<String, Value>) -> Result<()> {
    if fields.is_empty() {
        Ok(())
    } else {
        Err(Error::Value)
    }
}
pub fn elements(value: Value) -> Result<Vec<Value>> {
    match value {
        Value::Tuple(v) => Ok(v),
        _ => Err(Error::Value),
    }
}
