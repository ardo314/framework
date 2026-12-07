//! Method value metadata, independent of stream handles, flow control and delivery.
use crate::{
    contracts::{self, CallableKind},
    operations::core,
    protocol::ProtocolError,
};
use framework_runtime_core::World;
use framework_schema::{MemberKind, ValueType};
use std::collections::BTreeSet;

const MAX_WORK: usize = 32768;

/// Installed method types used by dynamic clients and invocation validation.
/// These descriptors are schemas, not registered streams or portable channel handles.
#[derive(Debug, Clone)]
pub struct MethodSchema {
    /// Ordered parameter tuple, including the empty tuple for a parameterless method.
    pub parameters: ValueType,
    /// Declared return type; no return is represented by the empty tuple.
    pub result: ValueType,
}
impl MethodSchema {
    /// Resolves an exact behaviour/service method, including inherited contracts.
    ///
    /// # Errors
    /// Rejects missing/non-executable types, unknown methods and lookup work overflow.
    pub fn resolve(world: &World, concrete: &str, method: &str) -> Result<Self, ProtocolError> {
        world.executable_type(concrete).map_err(core)?;
        let callable = contracts::callable(world, concrete, method, CallableKind::Function)?;
        match callable.definition {
            MemberKind::Function { parameters, result } => {
                inspect_streams(
                    world,
                    parameters.iter().map(|p| &p.value).chain(result.iter()),
                )?;
                Ok(Self {
                    parameters: ValueType::Tuple(
                        parameters.iter().map(|p| p.value.clone()).collect(),
                    ),
                    result: result.clone().unwrap_or_else(|| ValueType::Tuple(vec![])),
                })
            }
            _ => Err(ProtocolError::malformed()),
        }
    }

    /// Discovers stream element schemas through containers and installed named types.
    /// Each named definition is expanded once; repeated type expressions can occur.
    /// This describes schema occurrences, not runtime channel counts or instance paths.
    /// It does not choose a handle encoding, stream lifetime or delivery guarantee.
    ///
    /// # Errors
    /// Rejects missing/non-value named definitions and graphs exceeding the work guard.
    pub fn stream_elements<'a>(
        &'a self,
        world: &'a World,
    ) -> Result<Vec<&'a ValueType>, ProtocolError> {
        inspect_streams(world, [&self.parameters, &self.result])
    }
}

fn inspect_streams<'a>(
    world: &'a World,
    roots: impl IntoIterator<Item = &'a ValueType>,
) -> Result<Vec<&'a ValueType>, ProtocolError> {
    let mut pending: Vec<_> = roots.into_iter().take(MAX_WORK + 1).collect();
    let mut visited = BTreeSet::new();
    let mut work = 0usize;
    let mut streams = Vec::new();
    while let Some(ty) = pending.pop() {
        visit(&mut work, pending.len())?;
        match ty {
            ValueType::Stream(element) => {
                streams.push(element.as_ref());
                pending.push(element);
            }
            ValueType::List(inner) | ValueType::Option(inner) => pending.push(inner),
            ValueType::Tuple(values) => pending.extend(values.iter().take(MAX_WORK + 1)),
            ValueType::Result { ok, error } => {
                pending.extend(ok.iter().chain(error).map(|v| v.as_ref()))
            }
            ValueType::Named(id) if visited.insert(id.as_str()) => {
                let (owner, name) = id.rsplit_once('/').ok_or_else(ProtocolError::malformed)?;
                let declaration = world.declaration(owner).ok_or_else(|| {
                    ProtocolError::new("schema_error", "named callable value missing")
                })?;
                let mut found = None;
                for member in &declaration.members {
                    visit(&mut work, pending.len())?;
                    if member.name == name {
                        found = Some(&member.definition);
                        break;
                    }
                }
                match found {
                    Some(MemberKind::Alias { value }) => pending.push(value),
                    Some(MemberKind::Record { fields }) => {
                        pending.extend(fields.iter().take(MAX_WORK + 1).map(|f| &f.value))
                    }
                    Some(MemberKind::Variant { cases }) => pending.extend(
                        cases
                            .iter()
                            .filter_map(|c| c.payload.as_ref())
                            .take(MAX_WORK + 1),
                    ),
                    Some(MemberKind::Enum { .. } | MemberKind::Flags { .. }) => {}
                    _ => {
                        return Err(ProtocolError::new(
                            "schema_error",
                            "not a named value definition",
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(streams)
}

fn visit(work: &mut usize, pending: usize) -> Result<(), ProtocolError> {
    *work = work.saturating_add(1);
    if work.saturating_add(pending) > MAX_WORK {
        return Err(ProtocolError::new(
            "schema_limit",
            "callable value graph exceeds limit",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use framework_runtime_core::{EncodingLimits, Value, WorldStore};
    use framework_schema::{SchemaSource, compile_packages};

    #[test]
    fn inherited_stream_signatures_expand_aliases_records_variants_and_nested_containers() {
        let packages = compile_packages(&[SchemaSource {
            name: "streams.framework",
            text: "package test:streams@1.0.0; interface base { type chunks = stream<list<u8>>; record input { data: option<chunks>, count: u64 } variant output { done, numbers(stream<u16>) } duplex: func(input: input) -> result<output, string>; nested: func(data: list<stream<stream<u32>>>); plain: func() -> u64; } interface left implements base; interface right implements base; behaviour device implements left, right; service worker implements base;",
        }]).unwrap();
        let mut store = WorldStore::new().unwrap();
        let id = store.create_world().unwrap();
        let world = store.world_mut(id).unwrap();
        world.install_packages(&packages).unwrap();
        for concrete in ["test:streams@1.0.0/device", "test:streams@1.0.0/worker"] {
            let schema = MethodSchema::resolve(world, concrete, "duplex").unwrap();
            let elements = schema.stream_elements(world).unwrap();
            assert_eq!(elements.len(), 2);
            assert!(elements.contains(&&ValueType::Primitive("u16".into())));
            assert!(
                elements.contains(&&ValueType::List(Box::new(ValueType::Primitive(
                    "u8".into()
                ))))
            );
            // Metadata inspection must not make live handles valid ordinary encoded values.
            let codec = world.value_codec(EncodingLimits::default()).unwrap();
            assert!(
                codec
                    .encode(
                        &ValueType::Stream(Box::new(ValueType::Primitive("u16".into()))),
                        &Value::U64(1)
                    )
                    .is_err()
            );
            let plain = MethodSchema::resolve(world, concrete, "plain").unwrap();
            assert!(plain.stream_elements(world).unwrap().is_empty());
            assert!(MethodSchema::resolve(world, concrete, "missing").is_err());
        }
        let nested = MethodSchema::resolve(world, "test:streams@1.0.0/device", "nested").unwrap();
        assert_eq!(nested.result, ValueType::Tuple(vec![]));
        let elements = nested.stream_elements(world).unwrap();
        assert_eq!(elements.len(), 2);
        assert!(elements.contains(&&ValueType::Primitive("u32".into())));
        assert!(
            elements.contains(&&ValueType::Stream(Box::new(ValueType::Primitive(
                "u32".into()
            ))))
        );
    }

    #[test]
    fn method_value_graph_inspection_rejects_excessive_work_and_non_value_names() {
        let mut store = WorldStore::new().unwrap();
        let id = store.create_world().unwrap();
        let world = store.world(id).unwrap();
        let huge = MethodSchema {
            parameters: ValueType::Tuple(vec![ValueType::Primitive("u8".into()); MAX_WORK + 1]),
            result: ValueType::Tuple(vec![]),
        };
        assert_eq!(
            huge.stream_elements(world).unwrap_err().code,
            "schema_limit"
        );
        let missing = MethodSchema {
            parameters: ValueType::Named("missing:types@1.0.0/base/value".into()),
            result: ValueType::Tuple(vec![]),
        };
        assert_eq!(
            missing.stream_elements(world).unwrap_err().code,
            "schema_error"
        );
    }
}
