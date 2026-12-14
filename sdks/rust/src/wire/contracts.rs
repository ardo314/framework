//! Bounded inherited callable lookup over installed, compiler-validated metadata.
use crate::data::World;
use crate::schema::{CanonicalDeclaration, MemberKind, ValueType};
use crate::wire::protocol::ProtocolError;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(crate) enum CallableKind {
    Function,
    Event,
}
pub(crate) struct Callable<'a> {
    pub owner: &'a str,
    pub definition: &'a MemberKind,
}

fn find<'a, T>(
    world: &'a World,
    root: &str,
    mut select: impl FnMut(&'a CanonicalDeclaration) -> Option<T>,
) -> Result<Option<T>, ProtocolError> {
    let mut pending = vec![root];
    let mut visited = BTreeSet::new();
    let mut work = 0usize;
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let declaration = world
            .declaration(id)
            .ok_or_else(|| ProtocolError::new("schema_error", "callable declaration missing"))?;
        work = work
            .saturating_add(1)
            .saturating_add(declaration.members.len());
        if work.saturating_add(pending.len()) > 32768 {
            return Err(ProtocolError::new(
                "schema_limit",
                "callable lookup exceeds work limit",
            ));
        }
        if let Some(selected) = select(declaration) {
            return Ok(Some(selected));
        }
        pending.extend(declaration.implements.iter().map(String::as_str));
    }
    Ok(None)
}

pub(crate) fn callable<'a>(
    world: &'a World,
    root: &str,
    name: &str,
    kind: CallableKind,
) -> Result<Callable<'a>, ProtocolError> {
    find(world, root, |declaration| {
        declaration
            .members
            .iter()
            .find(|member| {
                member.name == name
                    && matches!(
                        (kind, &member.definition),
                        (CallableKind::Function, MemberKind::Function { .. })
                            | (CallableKind::Event, MemberKind::Event { .. })
                    )
            })
            .map(|member| Callable {
                owner: &declaration.id,
                definition: &member.definition,
            })
    })?
    .ok_or_else(|| match kind {
        CallableKind::Function => ProtocolError::new(
            "unknown_method",
            "function is not declared by the concrete type or its interfaces",
        ),
        CallableKind::Event => ProtocolError::new(
            "unknown_event",
            "event is not declared by the selected contract or its interfaces",
        ),
    })
}

/// A contract view must belong to this exact concrete type's inheritance graph.
/// Resolve diamonds and different inherited views to the event's declaration owner.
pub(crate) fn event<'a>(
    world: &'a World,
    concrete: &str,
    contract: &str,
    name: &str,
) -> Result<(&'a str, &'a ValueType), ProtocolError> {
    if find(world, concrete, |declaration| {
        (declaration.id == contract).then_some(())
    })?
    .is_none()
    {
        return Err(ProtocolError::new(
            "contract_mismatch",
            "concrete type does not implement selected contract",
        ));
    }
    let member = callable(world, contract, name, CallableKind::Event)?;
    match member.definition {
        MemberKind::Event { payload } => Ok((member.owner, payload)),
        _ => Err(ProtocolError::malformed()),
    }
}
