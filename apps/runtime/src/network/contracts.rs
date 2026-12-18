//! Bounded inherited callable lookup over installed, compiler-validated metadata.
use crate::World;
use crate::network::protocol::ProtocolError;
use framework_schema::{CanonicalDeclaration, MemberKind, ValueType};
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EncodingLimits, WorldStore};
    use framework_schema::{SchemaSource, compile_packages};

    #[test]
    fn inherited_event_views_share_one_origin_and_keep_methods_and_payloads_distinct() {
        let compiled = compile_packages(&[SchemaSource {
            name: "events.framework",
            text: "package test:events@1.0.0; record reading { value: u16 }\ninterface base {  changed: event<reading>; read: func() -> reading; } interface left implements base; interface right implements base; interface diamond implements left, right; interface unrelated { changed: event<string>; } behaviour device implements diamond { local: event<bool>; } service worker implements base { done: event<u64>; }",
        }]).unwrap();
        let mut store = WorldStore::new().unwrap();
        let id = store.create_world().unwrap();
        let world = store.world_mut(id).unwrap();
        world.install_packages(&compiled).unwrap();
        let device = "test:events@1.0.0/device";
        let base = "test:events@1.0.0/base";
        for view in [
            device,
            base,
            "test:events@1.0.0/diamond",
            "test:events@1.0.0/left",
        ] {
            let (origin, payload) = event(world, device, view, "changed").unwrap();
            assert_eq!(origin, base);
            assert_eq!(
                payload,
                &ValueType::Named("test:events@1.0.0/reading".into())
            );
            let codec = world
                .value_codec(EncodingLimits {
                    max_bytes: 8,
                    ..Default::default()
                })
                .unwrap();
            assert!(codec.decode(payload, &[0x81, 7]).is_ok());
            assert!(codec.decode(payload, &[0x81, 0x61, b'x']).is_err());
            assert!(codec.decode(payload, &[0x81, 7, 0]).is_err());
        }
        assert_eq!(
            event(world, device, device, "local").unwrap().1,
            &ValueType::Primitive("bool".into())
        );
        assert_eq!(
            event(world, "test:events@1.0.0/worker", base, "changed")
                .unwrap()
                .0,
            base
        );
        assert_eq!(
            event(world, device, "test:events@1.0.0/unrelated", "changed")
                .unwrap_err()
                .code,
            "contract_mismatch"
        );
        assert_eq!(
            event(world, device, base, "read").unwrap_err().code,
            "unknown_event"
        );
        assert_eq!(
            event(world, device, base, "local").unwrap_err().code,
            "unknown_event"
        );
        assert!(callable(world, device, "read", CallableKind::Function).is_ok());
        assert!(callable(world, device, "changed", CallableKind::Function).is_err());
    }
}
