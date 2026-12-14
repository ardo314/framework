//! Method value metadata, independent of stream handles, flow control and delivery.
use crate::data::World;
use crate::schema::{MemberKind, ValueType};
use crate::{
    protocol::ProtocolError,
    wire::contracts::{self, CallableKind},
    wire::core,
};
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
