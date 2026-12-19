use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use crate::{CompiledPackages, DistributionFiles};

/// The name and exact version of a validated nominal schema package.
pub(crate) struct NativePackageIdentity<'a> {
    pub(crate) namespace: &'a str,
    pub(crate) name: &'a str,
    pub(crate) version: &'a str,
}

impl<'a> NativePackageIdentity<'a> {
    pub(crate) fn from_compiled(identity: &'a str) -> Self {
        let (base, version) = identity.split_once('@').expect("compiled identity");
        let (namespace, name) = base.split_once(':').expect("compiled namespace");
        Self {
            namespace,
            name,
            version,
        }
    }

    pub(crate) fn flat_name(&self) -> String {
        format!("{}-{}", self.namespace, self.name)
    }
}
/// Native distribution formats supported by the schema compiler.
#[derive(Debug, Clone, Copy)]
pub enum NativeLanguage {
    Python,
    Rust,
    TypeScript,
}

/// Failure to plan or generate a recursive native package tree.
#[derive(Debug, thiserror::Error)]
pub enum NativePackageError {
    #[error("root schema package `{0}` not found")]
    MissingRoot(String),
    #[error("native output directory `{directory}` conflicts for `{first}` and `{second}`")]
    DirectoryConflict {
        directory: String,
        first: String,
        second: String,
    },
    #[error(transparent)]
    Python(#[from] crate::PythonPackageError),
    #[error(transparent)]
    Rust(#[from] crate::RustPackageError),
    #[error(transparent)]
    TypeScript(#[from] crate::TypeScriptPackageError),
}

/// Generate each exact package in the root's dependency closure once per language.
/// Files are relative to a language-first output tree, with native module names as
/// package directories. Simultaneous versions receive version-qualified directories.
pub fn generate_native_packages(
    packages: &CompiledPackages,
    root: &str,
    languages: &[NativeLanguage],
) -> Result<DistributionFiles, NativePackageError> {
    let closure = packages
        .dependency_closure(root)
        .ok_or_else(|| NativePackageError::MissingRoot(root.into()))?;
    let graph = closure
        .packages()
        .iter()
        .map(|package| {
            let schema = package.schema();
            (
                schema.package.clone(),
                schema
                    .dependencies
                    .iter()
                    .map(|d| d.package.clone())
                    .collect(),
            )
        })
        .collect();
    let order =
        crate::validate::dependency_order(&graph, &BTreeMap::new(), "package dependency cycle")
            .expect("compiled graph is acyclic");
    let mut counts = BTreeMap::new();
    let mut flat_names: BTreeMap<String, BTreeSet<_>> = BTreeMap::new();
    for identity in &order {
        let native = NativePackageIdentity::from_compiled(identity);
        *counts.entry((native.namespace, native.name)).or_insert(0) += 1;
        flat_names
            .entry(native.flat_name())
            .or_default()
            .insert((native.namespace, native.name));
    }
    let mut files = DistributionFiles::new();
    for language in languages {
        let mut directories = BTreeMap::new();
        for identity in &order {
            let native = NativePackageIdentity::from_compiled(identity);
            let mut name = native.flat_name().replace('-', "_");
            // Scoped npm packages can share a flattened name. Preserve the scope
            // boundary in their directories without changing either npm identity.
            if flat_names[&native.flat_name()].len() > 1 {
                name = format!("{}@{}", native.namespace, native.name);
            }
            if counts[&(native.namespace, native.name)] > 1 {
                name.push('@');
                name.push_str(native.version);
            }
            let (folder, distribution) = match language {
                NativeLanguage::Python => (
                    "py",
                    crate::generate_python_distribution(&closure, identity)?,
                ),
                NativeLanguage::Rust => (
                    "rust",
                    crate::generate_rust_distribution(&closure, identity)?,
                ),
                NativeLanguage::TypeScript => (
                    "ts",
                    crate::generate_typescript_distribution(&closure, identity)?,
                ),
            };
            if let Some(first) = directories.insert(name.to_ascii_lowercase(), identity.clone()) {
                return Err(NativePackageError::DirectoryConflict {
                    directory: name,
                    first,
                    second: identity.clone(),
                });
            }
            let directory = PathBuf::from(folder).join(name);
            files.extend(
                distribution
                    .into_iter()
                    .map(|(path, source)| (directory.join(path), source)),
            );
        }
    }
    Ok(files)
}
