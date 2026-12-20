//! Portable canonical reflection model, owned by the Rust SDK.
use crate::data::MetadataError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageDependency {
    pub package: String,
    pub fingerprint: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanonicalDeclaration {
    pub name: String,
    pub id: String,
    pub kind: DeclarationKind,
    pub implements: Vec<String>,
    pub members: Vec<Member>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanonicalSchema {
    pub format: String,
    pub package: String,
    pub dependencies: Vec<PackageDependency>,
    pub declarations: Vec<CanonicalDeclaration>,
}
/// A portable reflection row, usable by generated contracts without an IDL compiler.
#[derive(Debug, Clone, Copy)]
pub struct SchemaRow<'a> {
    pub package: &'a str,
    pub fingerprint: &'a str,
    pub canonical: &'a [u8],
}
/// A checked source package supplied by generated SDK bindings.
#[derive(Debug, Clone, Copy)]
pub struct SchemaSource<'a> {
    pub package: &'a str,
    pub fingerprint: &'a str,
    pub source: &'a str,
}
#[derive(Debug, Clone)]
pub struct SchemaPackage {
    schema: CanonicalSchema,
    fingerprint: String,
    canonical: Vec<u8>,
}
impl SchemaPackage {
    pub fn schema(&self) -> &CanonicalSchema {
        &self.schema
    }
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
    pub fn canonical_bytes(&self) -> &[u8] {
        &self.canonical
    }
    fn from_row(row: SchemaRow<'_>) -> Result<Self, MetadataError> {
        if row.canonical.len() > 16 * 1024 * 1024 {
            return Err(invalid("reflection byte limit"));
        }
        let schema: CanonicalSchema = serde_json::from_slice(row.canonical)
            .map_err(|_| invalid("invalid canonical schema"))?;
        let json =
            serde_json::to_value(&schema).map_err(|_| invalid("invalid canonical schema"))?;
        let canonical =
            serde_json::to_vec(&json).map_err(|_| invalid("invalid canonical schema"))?;
        let mut hash = Sha256::new();
        hash.update(b"framework-schema-sha256-v0.1\0");
        hash.update(&canonical);
        if canonical != row.canonical
            || format!("sha256:{:x}", hash.finalize()) != row.fingerprint
            || schema.package != row.package
            || schema.format != "framework-schema-ir-v0.1"
        {
            return Err(invalid("canonical schema identity/fingerprint mismatch"));
        }
        package_id(&schema.package)?;
        Ok(Self {
            schema,
            fingerprint: row.fingerprint.into(),
            canonical,
        })
    }
}
#[derive(Debug, Clone)]
pub struct SchemaPackages {
    packages: Vec<SchemaPackage>,
}
impl SchemaPackages {
    pub fn packages(&self) -> &[SchemaPackage] {
        &self.packages
    }
    pub fn package(&self, id: &str) -> Option<&SchemaPackage> {
        self.packages.iter().find(|p| p.schema.package == id)
    }
}
fn invalid(message: &str) -> MetadataError {
    MetadataError::Invalid(message.into())
}
fn name(value: &str) -> bool {
    value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
fn package_id(id: &str) -> Result<(), MetadataError> {
    let (path, version) = id
        .rsplit_once('@')
        .ok_or_else(|| invalid("invalid package identity"))?;
    let (namespace, package) = path
        .split_once(':')
        .ok_or_else(|| invalid("invalid package identity"))?;
    if !name(namespace) || !name(package) || semver::Version::parse(version).is_err() {
        return Err(invalid("invalid package identity"));
    }
    Ok(())
}
/// Load and validate detached canonical metadata, independently of any runtime/compiler.
pub fn from_rows(rows: &[SchemaRow<'_>]) -> Result<SchemaPackages, MetadataError> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut total = 0usize;
    let mut packages = BTreeMap::new();
    for row in rows {
        total = total
            .checked_add(row.canonical.len())
            .ok_or_else(|| invalid("reflection byte limit"))?;
        if total > 16 * 1024 * 1024 {
            return Err(invalid("reflection byte limit"));
        }
        let package = SchemaPackage::from_row(*row)?;
        if packages
            .insert(package.schema.package.clone(), package)
            .is_some()
        {
            return Err(invalid("duplicate package"));
        }
    }
    let mut declarations = BTreeMap::new();
    let mut definitions = BTreeMap::new();
    let mut work = 32768usize;
    for package in packages.values() {
        let mut previous = "";
        let mut dependencies = BTreeSet::new();
        for dependency in &package.schema.dependencies {
            tick(&mut work)?;
            if !dependencies.insert(&dependency.package)
                || packages
                    .get(&dependency.package)
                    .is_none_or(|p| p.fingerprint != dependency.fingerprint)
            {
                return Err(invalid("dependency fingerprint mismatch"));
            }
        }
        for declaration in &package.schema.declarations {
            tick(&mut work)?;
            if !name(&declaration.name)
                || declaration.name.as_str() <= previous
                || declaration.id != format!("{}/{}", package.schema.package, declaration.name)
            {
                return Err(invalid("invalid declaration identity/order"));
            }
            previous = &declaration.name;
            if declarations
                .insert(declaration.id.as_str(), declaration)
                .is_some()
            {
                return Err(invalid("duplicate declaration"));
            }
            if declaration.kind == DeclarationKind::Type
                && (declaration.members.len() != 1
                    || declaration.members[0].name != declaration.name)
            {
                return Err(invalid(
                    "a type declaration requires exactly one same-named value definition",
                ));
            }
            let mut members = BTreeSet::new();
            for member in &declaration.members {
                tick(&mut work)?;
                if !name(&member.name) || !members.insert(&member.name) {
                    return Err(invalid("invalid/duplicate member"));
                }
                if member.definition.is_value() {
                    definitions.insert(declaration.id.clone(), &member.definition);
                }
                let allowed = match declaration.kind {
                    DeclarationKind::Component => {
                        matches!(member.definition, MemberKind::Field { .. })
                    }
                    DeclarationKind::Type => member.definition.is_value(),
                    DeclarationKind::Interface => matches!(
                        member.definition,
                        MemberKind::Function { .. } | MemberKind::Event { .. }
                    ),
                    DeclarationKind::Behaviour | DeclarationKind::Service => matches!(
                        member.definition,
                        MemberKind::Function { .. } | MemberKind::Event { .. }
                    ),
                    DeclarationKind::Relationship | DeclarationKind::System => false,
                };
                if !allowed {
                    return Err(invalid("invalid member kind"));
                }
            }
        }
    }
    for declaration in declarations.values() {
        let package_id = declaration
            .id
            .split('/')
            .next()
            .ok_or_else(|| invalid("invalid identity"))?;
        let package = &packages[package_id];
        let visible = |id: &str| -> Result<(), MetadataError> {
            let owner = id
                .split('/')
                .next()
                .ok_or_else(|| invalid("invalid reference"))?;
            if owner != package_id
                && !package
                    .schema
                    .dependencies
                    .iter()
                    .any(|d| d.package == owner)
            {
                return Err(invalid("reference requires a declared package dependency"));
            }
            Ok(())
        };
        if matches!(
            declaration.kind,
            DeclarationKind::Type
                | DeclarationKind::Component
                | DeclarationKind::Relationship
                | DeclarationKind::System
        ) && !declaration.implements.is_empty()
        {
            return Err(invalid("invalid inheritance kind"));
        }
        for parent in &declaration.implements {
            visible(parent)?;
        }
        let mut ancestors = BTreeSet::new();
        let mut todo = vec![(declaration.id.as_str(), false)];
        let mut active = BTreeSet::new();
        while let Some((id, exit)) = todo.pop() {
            tick(&mut work)?;
            if exit {
                active.remove(id);
                continue;
            }
            if active.contains(id) {
                return Err(invalid("cyclic inheritance"));
            }
            if !ancestors.insert(id) {
                continue;
            }
            active.insert(id);
            todo.push((id, true));
            let item = declarations
                .get(id)
                .ok_or_else(|| invalid("unknown ancestor"))?;
            let mut direct = BTreeSet::new();
            for parent in &item.implements {
                if !direct.insert(parent)
                    || declarations
                        .get(parent.as_str())
                        .is_none_or(|p| p.kind != DeclarationKind::Interface)
                {
                    return Err(invalid("invalid implemented interface"));
                }
                todo.push((parent, false));
            }
        }
        for member in &declaration.members {
            let mut roots = Vec::new();
            match &member.definition {
                MemberKind::Record { fields }
                | MemberKind::Function {
                    parameters: fields, ..
                } => {
                    let mut names = BTreeSet::new();
                    for field in fields {
                        tick(&mut work)?;
                        if !name(&field.name) || !names.insert(&field.name) {
                            return Err(invalid("invalid/duplicate field"));
                        }
                        roots.push(&field.value);
                    }
                    if let MemberKind::Function {
                        result: Some(result),
                        ..
                    } = &member.definition
                    {
                        roots.push(result);
                    }
                }
                MemberKind::Variant { cases } => {
                    if cases.is_empty() {
                        return Err(invalid("empty variant"));
                    }
                    let mut names = BTreeSet::new();
                    for case in cases {
                        tick(&mut work)?;
                        if !name(&case.name) || !names.insert(&case.name) {
                            return Err(invalid("invalid variant case"));
                        }
                        if let Some(payload) = &case.payload {
                            roots.push(payload);
                        }
                    }
                }
                MemberKind::Enum { cases } | MemberKind::Flags { cases } => {
                    if cases.is_empty() && matches!(member.definition, MemberKind::Enum { .. }) {
                        return Err(invalid("empty enum"));
                    }
                    let mut names = BTreeSet::new();
                    for case in cases {
                        tick(&mut work)?;
                        if !name(case) || !names.insert(case) {
                            return Err(invalid("invalid enum/flag case"));
                        }
                    }
                }
                MemberKind::Alias { value } | MemberKind::Field { value } => roots.push(value),
                MemberKind::Event { payload } => roots.push(payload),
            }
            let mut todo: Vec<_> = roots.into_iter().map(|t| (t, 0)).collect();
            while let Some((ty, depth)) = todo.pop() {
                tick(&mut work)?;
                if depth > 64 {
                    return Err(invalid("schema nesting limit"));
                }
                match ty {
                    ValueType::Primitive(value) => {
                        if ![
                            "bool",
                            "u8",
                            "u16",
                            "u32",
                            "u64",
                            "s8",
                            "s16",
                            "s32",
                            "s64",
                            "f32",
                            "f64",
                            "char",
                            "string",
                            "entity-ref",
                            "blob",
                        ]
                        .contains(&value.as_str())
                        {
                            return Err(invalid("unknown primitive"));
                        }
                    }
                    ValueType::Named(value) => {
                        visible(value)?;
                        if !definitions.contains_key(value) {
                            return Err(invalid("unknown named definition"));
                        }
                    }
                    ValueType::BehaviourRef(value) | ValueType::ServiceRef(value) => {
                        visible(value)?;
                        let expected = if matches!(ty, ValueType::BehaviourRef(_)) {
                            DeclarationKind::Behaviour
                        } else {
                            DeclarationKind::Service
                        };
                        if declarations.get(value.as_str()).is_none_or(|d| {
                            d.kind != expected && d.kind != DeclarationKind::Interface
                        }) {
                            return Err(invalid("invalid reference contract"));
                        }
                    }
                    ValueType::List(v) | ValueType::Option(v) | ValueType::Stream(v) => {
                        todo.push((v, depth + 1))
                    }
                    ValueType::Tuple(values) => todo.extend(values.iter().map(|v| (v, depth + 1))),
                    ValueType::Result { ok, error } => {
                        todo.extend(ok.iter().chain(error).map(|v| (v.as_ref(), depth + 1)))
                    }
                }
            }
        }
    }
    validate_graphs(&declarations, &definitions, &mut work)?;
    drop(declarations);
    drop(definitions);
    Ok(SchemaPackages {
        packages: packages.into_values().collect(),
    })
}
fn member_values(member: &MemberKind) -> Vec<&ValueType> {
    match member {
        MemberKind::Record { fields } => fields.iter().map(|f| &f.value).collect(),
        MemberKind::Variant { cases } => cases.iter().filter_map(|c| c.payload.as_ref()).collect(),
        MemberKind::Alias { value }
        | MemberKind::Field { value }
        | MemberKind::Event { payload: value } => vec![value],
        MemberKind::Function { parameters, result } => parameters
            .iter()
            .map(|f| &f.value)
            .chain(result.iter())
            .collect(),
        _ => vec![],
    }
}
fn inspect_values<'a>(
    roots: impl IntoIterator<Item = &'a ValueType>,
    work: &mut usize,
) -> Result<(bool, std::collections::BTreeSet<&'a str>), MetadataError> {
    let mut pending: Vec<_> = roots.into_iter().collect();
    let mut named = std::collections::BTreeSet::new();
    let mut stream = false;
    while let Some(value) = pending.pop() {
        tick(work)?;
        match value {
            ValueType::Named(id) => {
                named.insert(id.as_str());
            }
            ValueType::Stream(v) => {
                stream = true;
                pending.push(v);
            }
            ValueType::List(v) | ValueType::Option(v) => pending.push(v),
            ValueType::Tuple(values) => pending.extend(values),
            ValueType::Result { ok, error } => {
                pending.extend(ok.iter().chain(error).map(|v| v.as_ref()))
            }
            _ => {}
        }
    }
    Ok((stream, named))
}
fn validate_graphs(
    declarations: &std::collections::BTreeMap<&str, &CanonicalDeclaration>,
    definitions: &std::collections::BTreeMap<String, &MemberKind>,
    work: &mut usize,
) -> Result<(), MetadataError> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut inspected = BTreeMap::new();
    for (id, member) in definitions {
        inspected.insert(id.as_str(), inspect_values(member_values(member), work)?);
    }
    let mut done = BTreeSet::new();
    let mut active = BTreeSet::new();
    let mut transient = BTreeSet::new();
    for root in inspected.keys() {
        let mut pending = vec![(*root, false)];
        while let Some((id, exit)) = pending.pop() {
            tick(work)?;
            let (stream, named) = &inspected[id];
            if exit {
                active.remove(id);
                done.insert(id);
                if *stream || named.iter().any(|n| transient.contains(n)) {
                    transient.insert(id);
                }
            } else {
                if active.contains(id) {
                    return Err(invalid("recursive value definition"));
                }
                if done.contains(id) {
                    continue;
                }
                active.insert(id);
                pending.push((id, true));
                pending.extend(named.iter().map(|id| (*id, false)));
            }
        }
    }
    for declaration in declarations.values() {
        let mut origins = BTreeMap::new();
        let mut visited = BTreeSet::new();
        let mut pending = vec![*declaration];
        while let Some(item) = pending.pop() {
            tick(work)?;
            if !visited.insert(&item.id) {
                continue;
            }
            for member in &item.members {
                tick(work)?;
                if matches!(
                    member.definition,
                    MemberKind::Function { .. } | MemberKind::Event { .. }
                ) && origins
                    .insert(&member.name, &item.id)
                    .is_some_and(|id| id != &item.id)
                {
                    return Err(invalid("inherited callable collision"));
                }
            }
            for parent in &item.implements {
                pending.push(declarations[parent.as_str()]);
            }
        }
        for member in &declaration.members {
            if declaration.kind == DeclarationKind::Component
                || matches!(member.definition, MemberKind::Event { .. })
            {
                let (stream, named) = inspect_values(member_values(&member.definition), work)?;
                if stream || named.iter().any(|n| transient.contains(n)) {
                    return Err(invalid("stream in persistent state or event"));
                }
            }
        }
    }
    Ok(())
}
fn tick(work: &mut usize) -> Result<(), MetadataError> {
    *work = work
        .checked_sub(1)
        .ok_or_else(|| invalid("schema work limit"))?;
    Ok(())
}
/// Top-level declaration category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeclarationKind {
    /// Package-scoped named value definition.
    Type,
    /// Abstract callable contract containing functions and events.
    Interface,
    /// Entity data value.
    Component,
    /// Entity-scoped executable attachment.
    Behaviour,
    /// World-scoped singleton capability.
    Service,
    /// World-scoped processing declaration.
    System,
    /// Typed relationship declaration.
    Relationship,
}

/// A named member of a declaration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Member {
    /// Local kebab-case name.
    pub name: String,
    /// Member definition.
    #[serde(flatten)]
    pub definition: MemberKind,
}

/// Value and callable member definitions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MemberKind {
    /// Struct-like named value.
    Record { fields: Vec<Field> },
    /// Enumeration with ordered case tags.
    Enum { cases: Vec<String> },
    /// Flags with ordered bit positions.
    Flags { cases: Vec<String> },
    /// Tagged union with optional per-case payloads.
    Variant { cases: Vec<Case> },
    /// Named value-type alias.
    Alias { value: ValueType },
    /// Component field.
    Field { value: ValueType },
    /// Callable member, separate from runtime dispatch mechanics.
    Function {
        parameters: Vec<Field>,
        result: Option<ValueType>,
    },
    /// Typed application notification.
    Event { payload: ValueType },
}

impl MemberKind {
    pub(crate) fn is_value(&self) -> bool {
        matches!(
            self,
            Self::Record { .. }
                | Self::Alias { .. }
                | Self::Enum { .. }
                | Self::Flags { .. }
                | Self::Variant { .. }
        )
    }
}

/// A named record field or function parameter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Field {
    /// Field or parameter name.
    pub name: String,
    /// Schema value type.
    pub value: ValueType,
}

/// An ordered variant case.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Case {
    /// Case name.
    pub name: String,
    /// Optional payload type.
    pub payload: Option<ValueType>,
}

/// Provisional value algebra; named types are resolved to nominal IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum ValueType {
    /// Fixed-width scalar, string, char, entity reference or blob.
    Primitive(String),
    /// Exact nominal value type.
    Named(String),
    /// Homogeneous sequence.
    List(Box<ValueType>),
    /// Ordered heterogeneous product.
    Tuple(Vec<ValueType>),
    /// Optional value.
    Option(Box<ValueType>),
    /// Success and error payloads; a missing payload represents unit.
    Result {
        ok: Option<Box<ValueType>>,
        error: Option<Box<ValueType>>,
    },
    /// Ongoing sequence, allowed only in function signatures.
    Stream(Box<ValueType>),
    /// Exact concrete or abstract behaviour contract.
    BehaviourRef(String),
    /// Exact concrete or abstract service contract.
    ServiceRef(String),
}
