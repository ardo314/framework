use std::collections::{BTreeMap, BTreeSet};

use crate::{CanonicalDeclaration, Member, MemberKind, ValueType};

/// Shared method collection for SDK generators; compiled inheritance is acyclic.
pub(crate) fn functions<'a>(
    declaration: &'a CanonicalDeclaration,
    declarations: &'a BTreeMap<String, CanonicalDeclaration>,
) -> BTreeMap<String, (&'a str, &'a Member)> {
    members(declaration, declarations, |member| {
        matches!(member.definition, MemberKind::Function { .. })
    })
}

pub(crate) fn events<'a>(
    declaration: &'a CanonicalDeclaration,
    declarations: &'a BTreeMap<String, CanonicalDeclaration>,
) -> BTreeMap<String, (&'a str, &'a Member)> {
    members(declaration, declarations, |member| {
        matches!(member.definition, MemberKind::Event { .. })
    })
}

fn members<'a>(
    declaration: &'a CanonicalDeclaration,
    declarations: &'a BTreeMap<String, CanonicalDeclaration>,
    include: impl Fn(&Member) -> bool,
) -> BTreeMap<String, (&'a str, &'a Member)> {
    let mut ancestors = BTreeSet::new();
    let mut pending = declaration.implements.clone();
    while let Some(id) = pending.pop() {
        if ancestors.insert(id.clone()) {
            pending.extend(declarations[&id].implements.iter().cloned());
        }
    }
    let mut functions = BTreeMap::new();
    for owner in std::iter::once(declaration).chain(ancestors.iter().map(|id| &declarations[id])) {
        for member in &owner.members {
            if include(member) {
                functions
                    .entry(member.name.clone())
                    .or_insert((owner.id.as_str(), member));
            }
        }
    }
    functions
}

// Follow named values as well as containers: an empty optional stream still selects
// the transient call path. The compiled graph has already passed schema validation.
pub(crate) fn method_streaming(
    member: &crate::Member,
    graph: &BTreeMap<String, crate::CanonicalDeclaration>,
) -> bool {
    let MemberKind::Function { parameters, result } = &member.definition else {
        return false;
    };
    let mut pending: Vec<_> = parameters
        .iter()
        .map(|p| &p.value)
        .chain(result.iter())
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    while let Some(ty) = pending.pop() {
        match ty {
            ValueType::Stream(_) => return true,
            ValueType::Named(id) if seen.insert(id) => {
                let definition = &graph[id].members[0].definition;
                match definition {
                    MemberKind::Alias { value } => pending.push(value),
                    MemberKind::Record { fields } => {
                        pending.extend(fields.iter().map(|f| &f.value))
                    }
                    MemberKind::Variant { cases } => {
                        pending.extend(cases.iter().filter_map(|c| c.payload.as_ref()))
                    }
                    _ => {}
                }
            }
            ValueType::List(inner) | ValueType::Option(inner) => pending.push(inner),
            ValueType::Tuple(values) => pending.extend(values),
            ValueType::Result { ok, error } => {
                pending.extend(ok.iter().chain(error.iter()).map(Box::as_ref))
            }
            _ => {}
        }
    }
    false
}

pub(crate) fn package_names(
    packages: &crate::CompiledPackages,
    reserved: &[&str],
    lowercase: bool,
) -> BTreeMap<String, String> {
    crate::rust_names::allocate(
        packages.packages().iter().map(|p| {
            let identity = &p.schema().package;
            let (base, version) = identity.split_once('@').expect("compiled identity");
            let name = format!("{base}_v{version}")
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        if lowercase { c.to_ascii_lowercase() } else { c }
                    } else {
                        '_'
                    }
                })
                .collect();
            (identity.clone(), name)
        }),
        reserved,
        false,
    )
}
