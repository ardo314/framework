use crate::data::MetadataError as Error;
use crate::schema::{
    CanonicalDeclaration, DeclarationKind, MemberKind, SchemaPackage, SchemaPackages,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Debug)]
struct DeclarationEntry {
    package: Arc<SchemaPackage>,
    index: usize,
}

/// Immutable schema metadata indexed independently inside each world.
#[derive(Debug, Default)]
pub(crate) struct Registry {
    packages: BTreeMap<String, Arc<SchemaPackage>>,
    declarations: BTreeMap<Arc<str>, DeclarationEntry>,
    definitions: BTreeMap<String, (Arc<str>, usize)>,
}

impl Registry {
    pub fn install(&mut self, packages: &SchemaPackages) -> Result<(), Error> {
        // Check every incoming identity before publishing any of them.
        for incoming in packages.packages() {
            if let Some(installed) = self.packages.get(&incoming.schema().package) {
                if installed.fingerprint() != incoming.fingerprint() {
                    return Err(Error::SchemaConflict {
                        package: incoming.schema().package.clone(),
                        installed: installed.fingerprint().into(),
                        incoming: incoming.fingerprint().into(),
                    });
                }
            }
        }
        for incoming in packages.packages() {
            if self.packages.contains_key(&incoming.schema().package) {
                continue;
            }
            let package = Arc::new(incoming.clone());
            for (index, declaration) in package.schema().declarations.iter().enumerate() {
                let id: Arc<str> = declaration.id.as_str().into();
                for (member_index, member) in declaration.members.iter().enumerate() {
                    if matches!(
                        member.definition,
                        MemberKind::Record { .. }
                            | MemberKind::Enum { .. }
                            | MemberKind::Flags { .. }
                            | MemberKind::Variant { .. }
                            | MemberKind::Alias { .. }
                    ) {
                        self.definitions.insert(
                            format!("{}/{}", declaration.id, member.name),
                            (id.clone(), member_index),
                        );
                    }
                }
                self.declarations.insert(
                    id,
                    DeclarationEntry {
                        package: package.clone(),
                        index,
                    },
                );
            }
            self.packages
                .insert(package.schema().package.clone(), package);
        }
        Ok(())
    }

    pub fn package(&self, id: &str) -> Option<&SchemaPackage> {
        self.packages.get(id).map(Arc::as_ref)
    }
    pub fn packages(&self) -> impl Iterator<Item = &SchemaPackage> {
        self.packages.values().map(Arc::as_ref)
    }
    pub fn declaration(&self, id: &str) -> Option<&CanonicalDeclaration> {
        self.declarations
            .get(id)
            .map(|entry| &entry.package.schema().declarations[entry.index])
    }
    pub fn declarations(&self) -> impl Iterator<Item = &CanonicalDeclaration> {
        self.declarations
            .values()
            .map(|entry| &entry.package.schema().declarations[entry.index])
    }
    pub fn definition(&self, id: &str) -> Option<&MemberKind> {
        let (declaration, index) = self.definitions.get(id)?;
        Some(&self.declaration(declaration)?.members[*index].definition)
    }
    pub fn require_kind(&self, id: &str, expected: DeclarationKind) -> Result<Arc<str>, Error> {
        let (key, entry) = self
            .declarations
            .get_key_value(id)
            .ok_or_else(|| Error::TypeNotFound(id.into()))?;
        let actual = entry.package.schema().declarations[entry.index].kind;
        if actual != expected {
            return Err(Error::WrongTypeKind {
                type_id: id.into(),
                expected,
                actual,
            });
        }
        Ok(key.clone())
    }
    pub fn implements(&self, concrete: &str, target: &str) -> bool {
        let mut pending = vec![concrete];
        let mut visited = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if !visited.insert(id) {
                continue;
            }
            let Some(declaration) = self.declaration(id) else {
                continue;
            };
            if id == target {
                return true;
            }
            pending.extend(declaration.implements.iter().map(String::as_str));
        }
        false
    }
}
