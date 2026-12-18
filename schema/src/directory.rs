//! Local source-package discovery and exact dependency resolution.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use crate::{CompiledPackages, PackageError, SchemaSource, lexer};
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};

const MANIFEST: &str = "schema.toml";
const LOCK: &str = "schema.lock";
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum DirectoryError {
    #[error("{path}: {error}")]
    Io {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("{path}: {error}")]
    Manifest {
        path: PathBuf,
        #[source]
        error: Box<toml::de::Error>,
    },
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Compile(#[from] PackageError),
    #[error(transparent)]
    Lock(#[from] serde_json::Error),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    package: Metadata,
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    name: String,
    version: String,
}

struct Candidate {
    dir: PathBuf,
    name: String,
    version: Version,
    dependencies: BTreeMap<String, String>,
}

impl Candidate {
    fn identity(&self) -> String {
        format!("{}@{}", self.name, self.version)
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Lockfile {
    format: String,
    root: String,
    packages: BTreeMap<String, LockedPackage>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct LockedPackage {
    dependencies: BTreeMap<String, String>,
    fingerprint: Option<String>,
}

/// The exact compiled closure of a source package and its resolved root identity.
pub struct DirectoryCompilation {
    pub packages: CompiledPackages,
    pub root: String,
    /// All source inputs, used to protect them from output overwrites.
    pub inputs: Vec<PathBuf>,
    /// Total bytes read from local inputs.
    pub bytes_read: usize,
}

fn invalid(message: impl Into<String>) -> DirectoryError {
    DirectoryError::Invalid(message.into())
}
fn io_error(path: &Path, error: io::Error) -> DirectoryError {
    DirectoryError::Io {
        path: path.into(),
        error,
    }
}
fn read(path: &Path, remaining: &mut usize) -> Result<String, DirectoryError> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|e| io_error(path, e))?
        .take((*remaining as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| io_error(path, e))?;
    if bytes.len() > *remaining {
        return Err(invalid(format!(
            "{}: schema input byte limit exceeded",
            path.display()
        )));
    }
    *remaining -= bytes.len();
    String::from_utf8(bytes).map_err(|_| invalid(format!("{}: expected UTF-8", path.display())))
}

fn name_part(name: &str) -> bool {
    name.split('-').all(|segment| {
        segment
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_lowercase)
            && segment
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}
fn qualified(name: &str) -> Result<String, DirectoryError> {
    let (namespace, package) = name.split_once(':').unwrap_or(("schema", name));
    if !name_part(namespace) || !name_part(package) {
        return Err(invalid(format!("invalid package name `{name}`")));
    }
    Ok(format!("{namespace}:{package}"))
}
fn short_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn load_candidate(dir: PathBuf, remaining: &mut usize) -> Result<Candidate, DirectoryError> {
    let path = dir.join(MANIFEST);
    let manifest: Manifest =
        toml::from_str(&read(&path, remaining)?).map_err(|error| DirectoryError::Manifest {
            path: path.clone(),
            error: Box::new(error),
        })?;
    let name = qualified(&manifest.package.name)?;
    let version = Version::parse(&manifest.package.version)
        .map_err(|e| invalid(format!("{}: invalid version: {e}", path.display())))?;
    let mut aliases = BTreeSet::new();
    for (dependency, range) in &manifest.dependencies {
        qualified(dependency)?;
        if !aliases.insert(short_name(dependency)) {
            return Err(invalid(format!(
                "{}: ambiguous dependency name `{dependency}`",
                path.display()
            )));
        }
        range_matches(range, &version)?;
    }
    Ok(Candidate {
        dir,
        name,
        version,
        dependencies: manifest.dependencies,
    })
}

// Bare complete versions mean exact versions. Comparator sets use SemVer's
// prerelease semantics, with npm's whitespace-separated and OR alternatives.
fn range_matches(range: &str, version: &Version) -> Result<bool, DirectoryError> {
    let mut matched = false;
    for alternative in range.split("||") {
        let alternative = alternative.trim();
        if alternative.is_empty() {
            return Err(invalid(format!("invalid empty SemVer range in `{range}`")));
        }
        if let Ok(exact) = Version::parse(alternative) {
            matched |= &exact == version;
            continue;
        }
        let words: Vec<_> = alternative.split_whitespace().collect();
        if let [lower, "-", upper] = words.as_slice() {
            let requirement = VersionReq::parse(&format!(">={lower}, <={upper}"))
                .map_err(|e| invalid(format!("invalid SemVer range `{range}`: {e}")))?;
            matched |= requirement.matches(version);
            continue;
        }
        let mut comparators: Vec<String> = Vec::new();
        for word in words {
            if comparators.last().is_some_and(|last| {
                matches!(last.as_str(), ">" | ">=" | "<" | "<=" | "=" | "^" | "~")
            }) {
                if let Some(last) = comparators.last_mut() {
                    last.push_str(word);
                }
            } else {
                comparators.push(word.trim_end_matches(',').to_owned());
            }
        }
        // Bare complete versions are exact, and bare partial versions are wildcards.
        for comparator in &mut comparators {
            if Version::parse(comparator).is_ok() {
                comparator.insert(0, '=');
            } else if comparator.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                comparator.push_str(".*");
            }
        }
        let normalized = comparators.join(", ");
        let requirement = VersionReq::parse(&normalized)
            .map_err(|e| invalid(format!("invalid SemVer range `{range}`: {e}")))?;
        matched |= requirement.matches(version);
    }
    Ok(matched)
}

fn source_files(dir: &Path) -> Result<Vec<PathBuf>, DirectoryError> {
    let mut files = Vec::new();
    let mut pending = vec![dir.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| io_error(&dir, e))? {
            let entry = entry.map_err(|e| io_error(&dir, e))?;
            let kind = entry.file_type().map_err(|e| io_error(&entry.path(), e))?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "framework")
            {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    Ok(files)
}

// Convert versionless imports to exact imports while preserving file boundaries.
// The result is a self-contained reconstruction source understood by the runtime.
fn lower_file(
    path: &Path,
    text: &str,
    dependencies: &BTreeMap<String, String>,
) -> Result<String, DirectoryError> {
    let tokens = lexer::lex(text).map_err(|d| invalid(format!("{}:{d}", path.display())))?;
    let mut lowered = String::new();
    let mut copied = 0;
    let mut depth = 0usize;
    let mut at_item_start = true;
    for (index, token) in tokens.iter().enumerate() {
        let error = |message: &str| {
            invalid(format!(
                "{}:{}:{}: {message}",
                path.display(),
                token.span.line,
                token.span.column
            ))
        };
        match token.text.as_str() {
            "@" => return Err(error("versions belong in the package manifest")),
            "{" => depth += 1,
            "}" => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| error("unexpected closing brace"))?
            }
            "use" if at_item_start => {
                let name = tokens
                    .get(index + 1)
                    .ok_or_else(|| error("expected dependency name"))?;
                let dot = tokens
                    .get(index + 2)
                    .filter(|t| t.text == ".")
                    .ok_or_else(|| error("expected use package.{names};"))?;
                let identity = dependencies
                    .iter()
                    .find(|(key, _)| short_name(key) == name.text)
                    .map(|(_, exact)| exact)
                    .ok_or_else(|| error(&format!("undeclared dependency `{}`", name.text)))?;
                lowered.push_str(&text[copied..name.span.offset]);
                lowered.push_str(identity);
                copied = dot.span.offset + 1;
                // Preserve original line locations when imports span multiple lines.
                for _ in name.span.line..dot.span.line {
                    lowered.push('\n');
                }
            }
            _ => {}
        }
        if depth == 0 {
            at_item_start = matches!(token.text.as_str(), ";" | "}");
        } else {
            at_item_start = false;
        }
    }
    if depth != 0 {
        return Err(invalid(format!("{}: unclosed brace", path.display())));
    }
    lowered.push_str(&text[copied..]);
    Ok(lowered)
}

fn read_lock(path: &Path, root: &str, remaining: &mut usize) -> Result<Lockfile, DirectoryError> {
    let lock: Lockfile = serde_json::from_str(&read(path, remaining)?)?;
    if lock.root != root
        || lock.format != "framework-schema-lock-v1"
        || !lock.packages.contains_key(root)
    {
        return Err(invalid(format!(
            "{}: lockfile root or format changed; run update",
            path.display()
        )));
    }
    Ok(lock)
}

fn merge_locks(
    pins: &mut BTreeMap<String, LockedPackage>,
    lock: Lockfile,
) -> Result<(), DirectoryError> {
    for (identity, locked) in lock.packages {
        if let Some(previous) = pins.get_mut(&identity) {
            if previous.dependencies != locked.dependencies
                || previous
                    .fingerprint
                    .as_ref()
                    .zip(locked.fingerprint.as_ref())
                    .is_some_and(|(a, b)| a != b)
            {
                return Err(invalid(format!(
                    "conflicting lockfiles for `{identity}`; update the affected packages"
                )));
            }
            if previous.fingerprint.is_none() {
                previous.fingerprint = locked.fingerprint;
            }
        } else {
            pins.insert(identity, locked);
        }
    }
    Ok(())
}

/// Compile a local package directory. Sibling package directories and additional
/// candidate paths supply dependencies. An existing root lock pins the exact graph.
/// `update` explicitly replaces the lock; a first successful build creates one.
pub fn compile_directory(
    root: &Path,
    candidates: &[PathBuf],
    update: bool,
) -> Result<DirectoryCompilation, DirectoryError> {
    compile_directory_inner(root, candidates, update, true, MAX_BYTES)
}

/// Resolve a source package without writing a lockfile, within a caller's byte budget.
pub fn read_directory(
    root: &Path,
    candidates: &[PathBuf],
    max_bytes: usize,
) -> Result<DirectoryCompilation, DirectoryError> {
    compile_directory_inner(root, candidates, false, false, max_bytes)
}

fn compile_directory_inner(
    root: &Path,
    candidates: &[PathBuf],
    update: bool,
    write_lock: bool,
    max_bytes: usize,
) -> Result<DirectoryCompilation, DirectoryError> {
    let root = fs::canonicalize(root).map_err(|e| io_error(root, e))?;
    let mut remaining = max_bytes;
    let mut dirs = BTreeSet::from([root.clone()]);
    if let Some(parent) = root.parent() {
        for entry in fs::read_dir(parent).map_err(|e| io_error(parent, e))? {
            let entry = entry.map_err(|e| io_error(parent, e))?;
            if entry
                .file_type()
                .map_err(|e| io_error(&entry.path(), e))?
                .is_dir()
                && entry.path().join(MANIFEST).is_file()
            {
                dirs.insert(entry.path());
            }
        }
    }
    for candidate in candidates {
        dirs.insert(fs::canonicalize(candidate).map_err(|e| io_error(candidate, e))?);
    }
    let mut available = BTreeMap::new();
    let mut root_id = String::new();
    for dir in dirs {
        let candidate = load_candidate(dir, &mut remaining)?;
        let identity = candidate.identity();
        if candidate.dir == root {
            root_id = identity.clone();
        }
        if available.insert(identity.clone(), candidate).is_some() {
            return Err(invalid(format!(
                "multiple local packages claim `{identity}`"
            )));
        }
    }
    let lock_path = root.join(LOCK);
    let previous: Option<Lockfile> = if !update && lock_path.exists() {
        Some(read_lock(&lock_path, &root_id, &mut remaining)?)
    } else {
        None
    };
    let mut pins = previous
        .as_ref()
        .map(|lock| lock.packages.clone())
        .unwrap_or_default();
    let mut pending = vec![root_id.clone()];
    let mut resolved = BTreeMap::new();
    let mut owned = Vec::new();
    let mut source_locations = Vec::new();
    let mut inputs = available
        .values()
        .map(|candidate| candidate.dir.join(MANIFEST))
        .collect::<Vec<_>>();
    while let Some(identity) = pending.pop() {
        if resolved.contains_key(&identity) {
            continue;
        }
        let candidate = &available[&identity];
        let dependency_lock_path = candidate.dir.join(LOCK);
        if identity != root_id && dependency_lock_path.exists() {
            let dependency_lock = read_lock(&dependency_lock_path, &identity, &mut remaining)?;
            merge_locks(&mut pins, dependency_lock)?;
            inputs.push(dependency_lock_path);
        }
        let locked = pins.get(&identity);
        if previous.is_some() && locked.is_none() {
            return Err(invalid(format!(
                "missing lock entry for `{identity}`; run update"
            )));
        }
        let mut dependencies = BTreeMap::new();
        for (name, range) in &candidate.dependencies {
            let qualified_name = qualified(name)?;
            let pinned = locked
                .map(|entry| {
                    entry
                        .dependencies
                        .get(name)
                        .ok_or_else(|| invalid(format!("new dependency `{name}`; run update")))
                })
                .transpose()?;
            let mut matching = Vec::new();
            for (id, other) in &available {
                let name_matches = if name.contains(':') {
                    other.name == qualified_name
                } else {
                    short_name(&other.name) == name
                };
                if name_matches
                    && range_matches(range, &other.version)?
                    && pinned.is_none_or(|pin| pin == id)
                {
                    matching.push(other);
                }
            }
            if matching
                .iter()
                .map(|c| &c.name)
                .collect::<BTreeSet<_>>()
                .len()
                > 1
            {
                return Err(invalid(format!(
                    "{identity}: ambiguous dependency `{name}`; qualify the manifest name"
                )));
            }
            let chosen = matching
                .into_iter()
                .max_by(|a, b| a.version.cmp(&b.version))
                .ok_or_else(|| {
                    invalid(format!(
                        "{identity}: no available version of `{name}` satisfies `{range}`"
                    ))
                })?
                .identity();
            pending.push(chosen.clone());
            dependencies.insert(name.clone(), chosen);
        }
        if locked.is_some_and(|entry| entry.dependencies != dependencies) {
            return Err(invalid(format!(
                "{identity}: dependency graph changed; run update"
            )));
        }
        let mut source = format!("package {identity};\n");
        for exact in dependencies.values() {
            source.push_str(&format!("dependency {exact};\n"));
        }
        let mut locations = Vec::new();
        let mut line = 2 + dependencies.len();
        for path in source_files(&candidate.dir.join("src"))? {
            let text = read(&path, &mut remaining)?;
            let lowered = lower_file(&path, &text, &dependencies)?;
            source.push_str("fragment {\n");
            source.push_str(&lowered);
            source.push_str("\n}\n");
            let lines = lowered.bytes().filter(|byte| *byte == b'\n').count() + 1;
            locations.push((line + 1, line + 1 + lines, path.clone()));
            line += lines + 2;
            inputs.push(path);
        }
        owned.push((candidate.dir.join(MANIFEST).display().to_string(), source));
        source_locations.push(locations);
        resolved.insert(
            identity,
            LockedPackage {
                dependencies,
                fingerprint: None,
            },
        );
    }
    let sources = owned
        .iter()
        .map(|(name, text)| SchemaSource { name, text })
        .collect::<Vec<_>>();
    let packages = crate::compile_packages(&sources).map_err(|error| {
        if let PackageError::Diagnostic {
            source_name,
            mut diagnostic,
        } = error
        {
            let locations = &source_locations[diagnostic.span.source];
            if let Some((start, _, path)) = locations
                .iter()
                .find(|(start, end, _)| (*start..=*end).contains(&diagnostic.span.line))
            {
                diagnostic.span.line = diagnostic.span.line.saturating_sub(*start) + 1;
                return PackageError::Diagnostic {
                    source_name: path.display().to_string(),
                    diagnostic,
                };
            }
            PackageError::Diagnostic {
                source_name,
                diagnostic,
            }
        } else {
            error
        }
    })?;
    for package in packages.packages() {
        let id = &package.schema().package;
        if id != &root_id {
            resolved
                .get_mut(id)
                .ok_or_else(|| invalid("resolved package missing"))?
                .fingerprint = Some(package.fingerprint().into());
        }
    }
    for (identity, pinned) in &pins {
        if let Some(actual) = resolved.get(identity) {
            if pinned.dependencies != actual.dependencies
                || pinned
                    .fingerprint
                    .as_ref()
                    .is_some_and(|fingerprint| actual.fingerprint.as_ref() != Some(fingerprint))
            {
                return Err(invalid(format!(
                    "locked dependency graph or fingerprint changed for `{identity}`; run update"
                )));
            }
        }
    }
    let lock = Lockfile {
        format: "framework-schema-lock-v1".into(),
        root: root_id.clone(),
        packages: resolved,
    };
    if let Some(previous) = previous {
        if previous != lock {
            return Err(invalid(
                "locked dependency graph or fingerprint changed; run update",
            ));
        }
    } else if write_lock {
        let temp = root.join("schema.lock.tmp");
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)
            .map_err(|e| io_error(&temp, e))?;
        let result = (|| {
            let content = serde_json::to_string_pretty(&lock)?;
            file.write_all(content.as_bytes())
                .and_then(|_| file.write_all(b"\n"))
                .and_then(|_| file.sync_all())
                .map_err(|e| io_error(&temp, e))?;
            drop(file);
            fs::rename(&temp, &lock_path).map_err(|e| io_error(&lock_path, e))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result?;
    }
    if lock_path.exists() {
        inputs.push(lock_path);
    }
    Ok(DirectoryCompilation {
        packages,
        root: root_id,
        inputs,
        bytes_read: max_bytes - remaining,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_style_ranges() {
        for (range, version, expected) in [
            ("1.2.3", "1.2.4", false),
            ("^1.2.3", "1.9.9", true),
            ("^0.2.3", "0.3.0", false),
            ("~1.2.3", "1.3.0", false),
            (">=1.0.0 <2.0.0", "1.9.0", true),
            (">=1.0.0 <2.0.0", "2.0.0", false),
            ("1.*", "1.9.0", true),
            ("1.2.x", "1.2.9", true),
            ("1.2", "1.3.0", false),
            ("1.2.3 - 2.0.0", "2.0.0", true),
            ("1.2 - 2.0", "2.0.9", true),
            ("^1.0.0 || ^3.0.0", "3.4.0", true),
            ("*", "2.0.0-alpha", false),
            ("^2.0.0-alpha", "2.0.0-beta", true),
        ] {
            assert_eq!(
                range_matches(range, &Version::parse(version).unwrap()).unwrap(),
                expected,
                "{range} {version}"
            );
        }
        assert!(range_matches("invalid", &Version::new(1, 0, 0)).is_err());
    }
}
