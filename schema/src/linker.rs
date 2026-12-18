use std::collections::{BTreeMap, BTreeSet};

use crate::{
    CompiledPackage, CompiledPackages, Diagnostic, PackageDependency, Schema, Span, ValueType,
    lexer, parser, validate,
};

/// One complete package source with a diagnostic name, normally a file path.
#[derive(Debug, Clone, Copy)]
pub struct SchemaSource<'a> {
    /// Diagnostic-only name; does not participate in fingerprints.
    pub name: &'a str,
    /// UTF-8 extended-IDL source.
    pub text: &'a str,
}

/// Failure to parse, link or canonicalize a set of package sources.
#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    /// No input was supplied.
    #[error("at least one schema source is required")]
    NoSources,
    /// A source-located parser or semantic validation failure.
    #[error("{source_name}:{diagnostic}")]
    Diagnostic {
        /// Name of the offending input.
        source_name: String,
        /// Source location and explanation.
        #[source]
        diagnostic: Diagnostic,
    },
    /// Two inputs claim the same exact package identity with different definitions.
    #[error("conflicting definitions for `{package}` in `{first_source}` and `{second_source}`")]
    ConflictingDefinitions {
        /// Conflicting nominal identity.
        package: String,
        /// First definition's diagnostic name.
        first_source: String,
        /// Second definition's diagnostic name.
        second_source: String,
    },
    /// Canonical artifact serialization failed.
    #[error("cannot encode canonical schema: {0}")]
    Encoding(#[from] serde_json::Error),
}

/// Compiles explicitly supplied exact-version packages without fetching dependencies.
///
/// Equivalent duplicate definitions are deduplicated after semantic resolution;
/// conflicting same-identity definitions, missing exact dependencies and package
/// cycles are rejected. No schema compatibility or migration is inferred.
///
/// # Errors
/// Returns a source-named diagnostic, package identity conflict or encoding failure.
///
/// # Examples
/// ```
/// use framework_schema::{SchemaSource, compile_packages};
/// let source = SchemaSource {
///     name: "example.framework",
///     text: "package demo:example@1.0.0; component counter { value: u64 }",
/// };
/// let packages = compile_packages(&[source])?;
/// let package = packages.package("demo:example@1.0.0").expect("compiled package");
/// assert!(package.fingerprint().starts_with("sha256:"));
/// # Ok::<(), framework_schema::PackageError>(())
/// ```
pub fn compile_packages(sources: &[SchemaSource<'_>]) -> Result<CompiledPackages, PackageError> {
    if sources.is_empty() {
        return Err(PackageError::NoSources);
    }
    let mut schemas: Vec<Schema> = Vec::new();
    let mut indices = BTreeMap::new();
    let mut duplicates = Vec::new();
    for (source_id, source) in sources.iter().enumerate() {
        let tokens = lexer::lex_source(source.text, source_id).map_err(|d| located(d, sources))?;
        let schema = parser::parse(tokens).map_err(|d| located(d, sources))?;
        if let Some(&index) = indices.get(&schema.package) {
            duplicates.push((index, schema, source_id));
        } else {
            indices.insert(schema.package.clone(), schemas.len());
            schemas.push(schema);
        }
    }
    let compiled = link(schemas.clone(), sources)?;
    for (index, candidate, source_id) in duplicates {
        let original = &schemas[index];
        let first_source_id = original.span.source;
        let mut alternate = schemas.clone();
        alternate[index] = candidate;
        let alternative = match link(alternate, sources) {
            Ok(alternative) => Some(alternative),
            // A second definition may itself invalidate consumers of the first.
            // Report that as an identity conflict, but preserve encoding failures.
            Err(PackageError::Diagnostic { .. }) => None,
            Err(error) => return Err(error),
        };
        let equivalent = alternative.is_some_and(|alternative| {
            alternative
                .package(&original.package)
                .map(CompiledPackage::fingerprint)
                == compiled
                    .package(&original.package)
                    .map(CompiledPackage::fingerprint)
        });
        if !equivalent {
            return Err(PackageError::ConflictingDefinitions {
                package: original.package.clone(),
                first_source: sources[first_source_id].name.into(),
                second_source: sources[source_id].name.into(),
            });
        }
    }
    Ok(compiled)
}

fn located(diagnostic: Diagnostic, sources: &[SchemaSource<'_>]) -> PackageError {
    PackageError::Diagnostic {
        source_name: sources[diagnostic.span.source].name.into(),
        diagnostic,
    }
}

fn link(
    mut schemas: Vec<Schema>,
    sources: &[SchemaSource<'_>],
) -> Result<CompiledPackages, PackageError> {
    let available: BTreeSet<_> = schemas.iter().map(|s| s.package.clone()).collect();
    let mut graph = BTreeMap::new();
    let mut spans = BTreeMap::new();
    for schema in &schemas {
        let mut dependencies = BTreeSet::new();
        let mut span = schema.span;
        for dependency in &schema.dependencies {
            if !available.contains(dependency) {
                return Err(located(
                    Diagnostic::new(
                        span,
                        format!("missing exact dependency package `{dependency}`"),
                    ),
                    sources,
                ));
            }
            dependencies.insert(dependency.clone());
        }
        for import in &schema.imports {
            if import.package != schema.package {
                if !available.contains(&import.package) {
                    return Err(located(
                        Diagnostic::new(
                            import.span,
                            format!("missing exact dependency package `{}`", import.package),
                        ),
                        sources,
                    ));
                }
                dependencies.insert(import.package.clone());
                span = import.span;
            }
        }
        for declaration in &schema.declarations {
            let mut targets: Vec<_> = declaration
                .implements
                .iter()
                .map(|target| (target.as_str(), declaration.span))
                .collect();
            for member in &declaration.members {
                for value in validate::values(member) {
                    reference_targets(value, member.span, &mut targets);
                }
            }
            for (target, location) in targets {
                if let Some((package, _)) = target.split_once('/') {
                    if package == schema.package {
                        continue;
                    }
                    if !available.contains(package) {
                        return Err(located(
                            Diagnostic::new(
                                location,
                                format!("missing exact dependency package `{package}`"),
                            ),
                            sources,
                        ));
                    }
                    span = location;
                    dependencies.insert(package.to_owned());
                }
            }
        }
        spans.insert(schema.package.clone(), span);
        graph.insert(schema.package.clone(), dependencies);
    }
    let order = validate::dependency_order(&graph, &spans, "package dependency cycle")
        .map_err(|d| located(d, sources))?;
    validate::validate_all(&mut schemas).map_err(|d| located(d, sources))?;
    let schemas: BTreeMap<_, _> = schemas.iter().map(|s| (s.package.as_str(), s)).collect();
    let mut packages: BTreeMap<String, CompiledPackage> = BTreeMap::new();
    for identity in order {
        let dependencies = graph[&identity]
            .iter()
            .map(|package| PackageDependency {
                package: package.clone(),
                fingerprint: packages[package].fingerprint().into(),
            })
            .collect();
        let schema = schemas[identity.as_str()];
        let package = CompiledPackage::new(schema, dependencies, sources[schema.span.source].text)?;
        packages.insert(identity, package);
    }
    Ok(CompiledPackages {
        packages: packages.into_values().collect(),
    })
}

fn reference_targets<'a>(value: &'a ValueType, span: Span, targets: &mut Vec<(&'a str, Span)>) {
    value.visit(&mut |node| {
        if let ValueType::BehaviourRef(target) | ValueType::ServiceRef(target) = node {
            targets.push((target, span));
        }
    });
}
