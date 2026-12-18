use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{DeclarationKind, Member, Schema};

/// Direct dependency pinned to an exact nominal package and its definition hash.
#[derive(Debug, Clone, Serialize)]
pub struct PackageDependency {
    /// Exact nominal package identity.
    pub package: String,
    /// Domain-separated SHA-256 fingerprint of that dependency's canonical schema.
    pub fingerprint: String,
}

/// Resolved declaration without serialized import aliases or source locations.
#[derive(Debug, Clone, Serialize)]
pub struct CanonicalDeclaration {
    /// Local declaration name.
    pub name: String,
    /// Fully qualified nominal identity.
    pub id: String,
    /// World-model declaration category.
    pub kind: DeclarationKind,
    /// Sorted exact nominal interface IDs.
    pub implements: Vec<String>,
    /// Resolved member definitions, preserving ordered fields and cases.
    pub members: Vec<Member>,
}

/// Canonical IR for one package in the explicit v0.1 implementation format.
#[derive(Debug, Clone, Serialize)]
pub struct CanonicalSchema {
    /// Version of the canonical representation, separate from application versions.
    pub format: String,
    /// Exact nominal package identity.
    pub package: String,
    /// Sorted direct dependency identities and fingerprints.
    pub dependencies: Vec<PackageDependency>,
    /// Resolved declarations sorted by local name.
    pub declarations: Vec<CanonicalDeclaration>,
}

/// Immutable validated package with cached canonical bytes and fingerprint.
#[derive(Debug, Clone)]
pub struct CompiledPackage {
    source: String,
    reflection_source: String,
    schema: CanonicalSchema,
    fingerprint: String,
    canonical_bytes: Vec<u8>,
}

impl CompiledPackage {
    /// Returns the validated input used to reconstruct this package on recovery.
    /// Source text is excluded from canonical identity and fingerprints.
    pub fn source(&self) -> &str {
        &self.source
    }
    /// Validated reconstruction tokens without comments or source positions.
    pub fn reflection_source(&self) -> &str {
        &self.reflection_source
    }
    /// Returns resolved metadata. Source names and import aliases are excluded.
    pub fn schema(&self) -> &CanonicalSchema {
        &self.schema
    }

    /// Returns `sha256:` followed by 64 lowercase hexadecimal digits.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Returns the compact UTF-8 JSON bytes hashed after the domain separator.
    pub fn canonical_bytes(&self) -> &[u8] {
        &self.canonical_bytes
    }

    pub(crate) fn new(
        schema: &Schema,
        dependencies: Vec<PackageDependency>,
        source: &str,
    ) -> Result<Self, serde_json::Error> {
        let schema = CanonicalSchema {
            format: "framework-schema-ir-v0.1".into(),
            package: schema.package.clone(),
            dependencies,
            declarations: schema
                .declarations
                .iter()
                .map(|d| CanonicalDeclaration {
                    name: d.name.clone(),
                    id: d.id.clone(),
                    kind: d.kind,
                    implements: d.implements.clone(),
                    members: d.members.clone(),
                })
                .collect(),
        };
        let mut value = serde_json::to_value(&schema)?;
        // Explicit sorting remains deterministic even if another crate enables
        // serde_json's preserve_order feature through Cargo feature unification.
        value.sort_all_objects();
        let canonical_bytes = serde_json::to_vec(&value)?;
        let mut hash = Sha256::new();
        hash.update(b"framework-schema-sha256-v0.1\0");
        hash.update(&canonical_bytes);
        let fingerprint = format!("sha256:{:x}", hash.finalize());
        Ok(Self {
            source: source.into(),
            reflection_source: crate::lexer::lex(source)
                .expect("compiled source already lexed")
                .into_iter()
                .filter(|token| !token.text.is_empty())
                .map(|token| token.text)
                .collect::<Vec<_>>()
                .join(" "),
            schema,
            fingerprint,
            canonical_bytes,
        })
    }
}

/// A fully linked, validated set of exact-version packages.
#[derive(Debug, Clone)]
pub struct CompiledPackages {
    pub(crate) packages: Vec<CompiledPackage>,
}

impl CompiledPackages {
    /// Returns packages sorted by exact nominal identity, independent of input order.
    pub fn packages(&self) -> &[CompiledPackage] {
        &self.packages
    }

    /// Looks up one exact identity; no automatic compatible-version selection occurs.
    pub fn package(&self, identity: &str) -> Option<&CompiledPackage> {
        self.packages
            .binary_search_by(|p| p.schema.package.as_str().cmp(identity))
            .ok()
            .map(|i| &self.packages[i])
    }

    /// Selects one root and its exact transitive schema dependencies.
    pub(crate) fn dependency_closure(&self, root: &str) -> Option<Self> {
        let mut selected = std::collections::BTreeSet::new();
        let mut pending = vec![root];
        while let Some(identity) = pending.pop() {
            if selected.insert(identity) {
                let package = self.package(identity)?;
                pending.extend(
                    package
                        .schema()
                        .dependencies
                        .iter()
                        .map(|d| d.package.as_str()),
                );
            }
        }
        Some(Self {
            packages: self
                .packages
                .iter()
                .filter(|p| selected.contains(p.schema().package.as_str()))
                .cloned()
                .collect(),
        })
    }

    /// Emits a self-describing JSON bundle containing all schemas and fingerprints.
    ///
    /// # Errors
    /// Returns an encoding error if serialization fails.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        #[derive(Serialize)]
        struct Package<'a> {
            schema: &'a CanonicalSchema,
            fingerprint: &'a str,
        }
        #[derive(Serialize)]
        struct Bundle<'a> {
            format: &'static str,
            packages: Vec<Package<'a>>,
        }
        let bundle = Bundle {
            format: "framework-schema-bundle-v0.1",
            packages: self
                .packages
                .iter()
                .map(|p| Package {
                    schema: &p.schema,
                    fingerprint: &p.fingerprint,
                })
                .collect(),
        };
        let mut value = serde_json::to_value(bundle)?;
        value.sort_all_objects();
        serde_json::to_string_pretty(&value)
    }
}
