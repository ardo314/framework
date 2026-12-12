use std::collections::{BTreeMap, BTreeSet};

use crate::{CanonicalDeclaration, Member, MemberKind};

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
