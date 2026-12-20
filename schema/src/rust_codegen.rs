use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};
mod package;
mod sdk;
pub use package::{RustPackageError, generate_rust_distribution, generate_rust_sdk_package};

use crate::{
    CanonicalDeclaration, CompiledPackages, DeclarationKind, Member, MemberKind, Span, ValueType,
    rust_names as names, validate,
};

/// Generates dependency-free Rust values, exact IDs and stateless callable traits.
///
/// Include the output at crate root or inside one public module. Generated Host
/// contracts leave addresses, contexts, errors, blobs and streams to the SDK.
/// This emits no transport, execution registrations or per-entity objects.
pub fn generate_rust(packages: &CompiledPackages) -> String {
    Generator::new(packages, false).emit(packages)
}
/// Generates native SDK adapters and explicit value conversions, requiring framework-sdk.
pub fn generate_rust_sdk(packages: &CompiledPackages) -> String {
    Generator::new(packages, true).emit(packages)
}

fn emit_schema_sources(out: &mut String, packages: &CompiledPackages) {
    out.push_str("pub const SCHEMA_SOURCES: &[::framework_sdk::SchemaSource<'static>] = &[\n");
    for package in packages.packages() {
        writeln!(
            out,
            "::framework_sdk::SchemaSource {{ package: {:?}, fingerprint: {:?}, source: {:?} }},",
            package.schema().package,
            package.fingerprint(),
            package.reflection_source()
        )
        .expect("string write");
    }
    out.push_str("];\n");
}

/// Generate editable native Rust implementations for one root package.
pub fn scaffold_rust(packages: &CompiledPackages, root: &str) -> String {
    scaffold_with_import(
        packages,
        root,
        "mod bindings { include!(\"bindings.rs\"); }\n",
    )
}

/// Generate editable handlers importing the independent root crate.
pub fn scaffold_rust_package(
    packages: &CompiledPackages,
    root: &str,
) -> Result<String, RustPackageError> {
    let closure = packages
        .dependency_closure(root)
        .ok_or_else(|| RustPackageError::MissingRoot(root.into()))?;
    generate_rust_distribution(&closure, root)?;
    let name = crate::native_package::NativePackageIdentity::from_compiled(root)
        .flat_name()
        .replace('-', "_");
    Ok(scaffold_with_import(
        &closure,
        root,
        &format!("use {name}::linked as bindings;\n"),
    ))
}

fn scaffold_with_import(packages: &CompiledPackages, root: &str, import: &str) -> String {
    let generator = Generator::new(packages, true);
    let mut out = String::from(import);
    out.push_str("use framework_sdk::Result;\n");
    let concrete: Vec<_> = generator
        .sdk_declarations
        .values()
        .filter(|d| {
            d.id.split_once('/').is_some_and(|(p, _)| p == root)
                && matches!(
                    d.kind,
                    DeclarationKind::Behaviour | DeclarationKind::Service | DeclarationKind::System
                )
        })
        .collect();
    let implementations = names::allocate(
        concrete.iter().map(|d| {
            (
                d.id.clone(),
                format!("{}Implementation", names::camel(&d.name)),
            )
        }),
        &[],
        true,
    );
    for declaration in &concrete {
        let implementation = &implementations[&declaration.id];
        writeln!(out, "\nstruct {implementation};").unwrap();
        writeln!(
            out,
            "impl bindings::{}::InstanceImplementation for {implementation} {{",
            generator.declarations[&declaration.id]
        )
        .unwrap();
        let functions = crate::codegen_methods::functions(declaration, &generator.sdk_declarations);
        let methods = names::allocate(
            functions
                .keys()
                .map(|name| (name.clone(), names::snake(name))),
            &[],
            false,
        );
        for (wire, (_, member)) in functions {
            let MemberKind::Function { parameters, result } = &member.definition else {
                unreachable!("function")
            };
            let mut arguments = String::new();
            for (i, parameter) in parameters.iter().enumerate() {
                write!(
                    arguments,
                    ", _arg{i}: {}",
                    generator
                        .sdk_type(&parameter.value)
                        .replace("super::super::", "bindings::")
                )
                .unwrap();
            }
            let result = result.as_ref().map_or_else(
                || "()".into(),
                |r| {
                    generator
                        .sdk_type(r)
                        .replace("super::super::", "bindings::")
                },
            );
            writeln!(out, "    async fn {}(&self, _context: framework_sdk::CallContext{arguments}) -> Result<{result}> {{\n        // TODO: implement this handler.\n        Err(framework_sdk::Error::Value)\n    }}", methods[&wire]).unwrap();
        }
        out.push_str("}\n");
    }
    out.push_str(
        "\n#[tokio::main]\nasync fn main() -> Result<()> {\n    use framework_sdk::Capability;\n    let config = framework_sdk::PluginConfig::from_env()?;\n    let client = framework_sdk::PluginClient::connect(&config.url, &config.credential, &[Capability::Read, Capability::Write, Capability::InstallSchema, Capability::Execute], config.peer).await?;\n    let world = client.world(config.world).await?;\n    world.ensure_schema(bindings::SCHEMA_SOURCES).await?;\n",
    );
    for declaration in concrete {
        let binding = format!(
            "bindings::{}::bind_instance({})",
            generator.declarations[&declaration.id], implementations[&declaration.id]
        );
        match declaration.kind {
            DeclarationKind::Behaviour => writeln!(out, "    let entity = world.get_or_create_entity({:?}, None).await?;\n    entity.attach_behaviour({binding}).await?;", format!("{}/default", declaration.id)).unwrap(),
            DeclarationKind::Service => writeln!(out, "    world.attach_service({binding}).await?;").unwrap(),
            DeclarationKind::System => writeln!(out, "    world.attach_system({binding}).await?;").unwrap(),
            _ => unreachable!("concrete executable"),
        }
    }
    out.push_str("    client.run(async { tokio::signal::ctrl_c().await.map_err(|_| framework_sdk::Error::Closed) }).await\n}\n");
    out
}

struct RustType {
    path: String,
    host: bool,
}

struct Generator {
    sdk: bool,
    sdk_declarations: BTreeMap<String, CanonicalDeclaration>,
    packages: BTreeMap<String, String>,
    declarations: BTreeMap<String, String>,
    interfaces: BTreeMap<String, Vec<String>>,
    types: BTreeMap<String, RustType>,
}

impl Generator {
    fn new(packages: &CompiledPackages, sdk: bool) -> Self {
        let package_names = crate::codegen_methods::package_names(packages, &[], true);
        let mut declarations = BTreeMap::new();
        let mut interfaces = BTreeMap::new();
        let mut types = BTreeMap::new();
        let mut graph = BTreeMap::new();
        let mut direct_host = BTreeSet::new();
        for package in packages.packages() {
            let schema = package.schema();
            for declaration in &schema.declarations {
                let path = format!(
                    "{}::{}",
                    package_names[&schema.package],
                    names::snake(&declaration.name)
                );
                declarations.insert(declaration.id.clone(), path.clone());
                interfaces.insert(declaration.id.clone(), declaration.implements.clone());
                let members = names::allocate(
                    declaration
                        .members
                        .iter()
                        .filter(|m| validate::is_type(&m.definition))
                        .map(|m| (m.name.clone(), names::camel(&m.name))),
                    if sdk {
                        &["Type", "Calls", "Implementation", "Self", "Client"]
                    } else {
                        &["Type", "Calls", "Implementation", "Self"]
                    },
                    true,
                );
                if declaration.kind == DeclarationKind::Component {
                    types.insert(
                        declaration.id.clone(),
                        RustType {
                            path: format!("{path}::Value"),
                            host: false,
                        },
                    );
                    Self::dependencies(
                        &declaration.id,
                        &declaration.members,
                        &mut graph,
                        &mut direct_host,
                    );
                }
                for member in &declaration.members {
                    if let Some(name) = members.get(&member.name) {
                        let id = declaration.id.clone();
                        types.insert(
                            id.clone(),
                            RustType {
                                path: format!("{path}::{name}"),
                                host: false,
                            },
                        );
                        Self::dependencies(
                            &id,
                            std::slice::from_ref(member),
                            &mut graph,
                            &mut direct_host,
                        );
                    }
                }
            }
        }
        let spans = graph
            .keys()
            .map(|id| (id.clone(), Span::default()))
            .collect();
        for id in validate::dependency_order(&graph, &spans, "value cycle")
            .expect("compiled value graph is acyclic")
        {
            let host = direct_host.contains(&id) || graph[&id].iter().any(|id| types[id].host);
            types.get_mut(&id).expect("registered value node").host = host;
        }
        Self {
            sdk,
            sdk_declarations: if sdk {
                packages
                    .packages()
                    .iter()
                    .flat_map(|p| p.schema().declarations.iter())
                    .map(|d| (d.id.clone(), d.clone()))
                    .collect()
            } else {
                BTreeMap::new()
            },
            packages: package_names,
            declarations,
            interfaces,
            types,
        }
    }

    fn dependencies(
        id: &str,
        members: &[Member],
        graph: &mut BTreeMap<String, BTreeSet<String>>,
        hosts: &mut BTreeSet<String>,
    ) {
        let mut dependencies = BTreeSet::new();
        for member in members {
            for value in validate::values(member) {
                value.visit(&mut |node| match node {
                    ValueType::Named(id) => {
                        dependencies.insert(id.clone());
                    }
                    ValueType::Primitive(name)
                        if matches!(name.as_str(), "entity-ref" | "blob") =>
                    {
                        hosts.insert(id.into());
                    }
                    ValueType::Stream(_)
                    | ValueType::BehaviourRef(_)
                    | ValueType::ServiceRef(_) => {
                        hosts.insert(id.into());
                    }
                    _ => {}
                });
            }
        }
        graph.insert(id.into(), dependencies);
    }

    fn emit(&self, packages: &CompiledPackages) -> String {
        let mut out = if self.sdk {
            "// @generated by framework-schema; native SDK bindings v0.1.\npub use ::framework_sdk::binding as __framework;\n".to_owned()
        } else {
            include_str!("rust_support.rs.txt").to_owned()
        };
        if self.sdk {
            out.push_str("pub const SCHEMA_ROWS: &[::framework_sdk::SchemaRow<'static>] = &[\n");
            for package in packages.packages() {
                let canonical = std::str::from_utf8(package.canonical_bytes())
                    .expect("canonical JSON is UTF-8");
                writeln!(out, "::framework_sdk::SchemaRow {{ package: {:?}, fingerprint: {:?}, canonical: {:?}.as_bytes() }},", package.schema().package, package.fingerprint(), canonical).expect("string write");
            }
            out.push_str("];\n");
            emit_schema_sources(&mut out, packages);
        }
        for package in packages.packages() {
            self.emit_namespace(&mut out, package, false);
        }
        out
    }

    fn emit_namespace(&self, out: &mut String, package: &crate::CompiledPackage, own_row: bool) {
        let schema = package.schema();
        writeln!(
            out,
            "\n/// Schema package {:?}.\npub mod {} {{",
            schema.package, self.packages[&schema.package]
        )
        .expect("string write");
        writeln!(
            out,
            "pub const PACKAGE_ID: &str = {:?};\npub const PACKAGE_FINGERPRINT: &str = {:?};",
            schema.package,
            package.fingerprint()
        )
        .expect("string write");
        if own_row {
            let canonical =
                std::str::from_utf8(package.canonical_bytes()).expect("canonical JSON is UTF-8");
            writeln!(out, "pub const SCHEMA_ROW: ::framework_sdk::SchemaRow<'static> = ::framework_sdk::SchemaRow {{ package: PACKAGE_ID, fingerprint: PACKAGE_FINGERPRINT, canonical: {canonical:?}.as_bytes() }};").expect("string write");
        }
        for declaration in &schema.declarations {
            self.declaration(out, declaration, package.fingerprint());
        }
        out.push_str("}\n");
    }

    fn declaration(&self, out: &mut String, declaration: &CanonicalDeclaration, fingerprint: &str) {
        let support = "super::super::__framework";
        writeln!(
            out,
            "/// Schema {:?}.\npub mod {} {{",
            declaration.id,
            names::snake(&declaration.name)
        )
        .expect("string write");
        if declaration.kind == DeclarationKind::Component {
            let ty = &self.types[&declaration.id];
            let fields: Vec<_> = declaration
                .members
                .iter()
                .map(|m| {
                    let MemberKind::Field { value } = &m.definition else {
                        unreachable!("validated component field")
                    };
                    (m.name.as_str(), value)
                })
                .collect();
            self.record(out, "Value", ty.host, &fields);
            self.identity(out, "Value", ty.host, &declaration.id, fingerprint, 2);
        } else if declaration.kind != DeclarationKind::Type {
            out.push_str("#[derive(Debug, Clone, Copy, PartialEq, Eq)]\npub struct Type;\n");
            self.identity(out, "Type", false, &declaration.id, fingerprint, 2);
            if matches!(
                declaration.kind,
                DeclarationKind::Interface | DeclarationKind::Behaviour
            ) {
                writeln!(out, "impl {support}::BehaviourTarget for Type {{}}")
                    .expect("string write");
            }
            if matches!(
                declaration.kind,
                DeclarationKind::Interface | DeclarationKind::Service
            ) {
                writeln!(out, "impl {support}::ServiceTarget for Type {{}}").expect("string write");
            }
            for parent in self.ancestors(declaration) {
                writeln!(
                    out,
                    "impl {support}::Implements<super::super::{}::Type> for Type {{}}",
                    self.declarations[&parent]
                )
                .expect("string write");
            }
        }
        for member in &declaration.members {
            if validate::is_type(&member.definition) {
                self.value(out, declaration, member, fingerprint);
            }
        }
        if matches!(
            declaration.kind,
            DeclarationKind::Interface | DeclarationKind::Behaviour | DeclarationKind::Service
        ) {
            self.callables(out, declaration);
            self.events(out, declaration, fingerprint);
        }
        if self.sdk {
            self.sdk_declaration(out, declaration);
        }
        out.push_str("}\n");
    }

    // Breadth-first traversal deduplicates diamonds without recursion.
    fn ancestors(&self, declaration: &CanonicalDeclaration) -> BTreeSet<String> {
        let mut pending = declaration.implements.clone();
        let mut found = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if found.insert(id.clone()) {
                pending.extend(self.interfaces[&id].iter().cloned());
            }
        }
        found
    }

    fn identity(
        &self,
        out: &mut String,
        name: &str,
        host: bool,
        id: &str,
        fingerprint: &str,
        depth: usize,
    ) {
        let root = "super::".repeat(depth);
        let generic = if host {
            format!("<H: {root}__framework::Host>")
        } else {
            String::new()
        };
        let args = if host { "<H>" } else { "" };
        writeln!(out, "impl{generic} {name}{args} {{ pub const TYPE_ID: &'static str = {id:?}; pub const PACKAGE_FINGERPRINT: &'static str = {fingerprint:?}; }}").expect("string write");
        writeln!(out, "impl{generic} {root}__framework::SchemaType for {name}{args} {{ const TYPE_ID: &'static str = Self::TYPE_ID; const PACKAGE_FINGERPRINT: &'static str = Self::PACKAGE_FINGERPRINT; }}").expect("string write");
    }

    fn record(&self, out: &mut String, name: &str, host: bool, fields: &[(&str, &ValueType)]) {
        if !host {
            out.push_str("#[derive(Debug, Clone, PartialEq)]\n");
        }
        let generic = if host {
            "<H: super::super::__framework::Host>"
        } else {
            ""
        };
        writeln!(out, "pub struct {name}{generic} {{").expect("string write");
        for (name, value) in fields {
            writeln!(
                out,
                "pub {}: {},",
                names::snake(name),
                self.rust_type(value, 2)
            )
            .expect("string write");
        }
        out.push_str("}\n");
    }

    fn value(
        &self,
        out: &mut String,
        declaration: &CanonicalDeclaration,
        member: &Member,
        fingerprint: &str,
    ) {
        let id = declaration.id.clone();
        let ty = &self.types[&id];
        let name = ty.path.rsplit("::").next().expect("type path");
        let generic = if ty.host {
            "<H: super::super::__framework::Host>"
        } else {
            ""
        };
        match &member.definition {
            MemberKind::Record { fields } => self.record(
                out,
                name,
                ty.host,
                &fields
                    .iter()
                    .map(|f| (f.name.as_str(), &f.value))
                    .collect::<Vec<_>>(),
            ),
            MemberKind::Alias { value } => {
                if !ty.host {
                    out.push_str("#[derive(Debug, Clone, PartialEq)]\n");
                }
                writeln!(
                    out,
                    "pub struct {name}{generic}(pub {});",
                    self.rust_type(value, 2)
                )
                .expect("string write");
            }
            MemberKind::Enum { cases } | MemberKind::Flags { cases } => {
                if matches!(member.definition, MemberKind::Flags { .. }) {
                    out.push_str("#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]\n");
                    writeln!(out, "pub struct {name} {{").expect("string write");
                    for case in cases {
                        writeln!(out, "pub {}: bool,", names::snake(case)).expect("string write");
                    }
                } else {
                    out.push_str("#[derive(Debug, Clone, PartialEq)]\n");
                    writeln!(out, "pub enum {name} {{").expect("string write");
                    let variants = names::allocate(
                        cases.iter().map(|c| (c.clone(), names::camel(c))),
                        &["Self"],
                        true,
                    );
                    for case in cases {
                        writeln!(out, "{},", variants[case]).expect("string write");
                    }
                }
                out.push_str("}\n");
            }
            MemberKind::Variant { cases } => {
                if !ty.host {
                    out.push_str("#[derive(Debug, Clone, PartialEq)]\n");
                }
                writeln!(out, "pub enum {name}{generic} {{").expect("string write");
                let variants = names::allocate(
                    cases
                        .iter()
                        .map(|c| (c.name.clone(), names::camel(&c.name))),
                    &["Self"],
                    true,
                );
                for case in cases {
                    let payload = case
                        .payload
                        .as_ref()
                        .map(|v| format!("({})", self.rust_type(v, 2)))
                        .unwrap_or_default();
                    writeln!(out, "{}{payload},", variants[&case.name]).expect("string write");
                }
                out.push_str("}\n");
            }
            _ => unreachable!("validated named value definition"),
        }
        self.identity(out, name, ty.host, &id, fingerprint, 2);
    }

    fn rust_type(&self, value: &ValueType, depth: usize) -> String {
        let root = "super::".repeat(depth);
        match value {
            ValueType::Primitive(name) => match name.as_str() {
                "string" => "::std::string::String".into(),
                "entity-ref" => format!("{root}__framework::EntityRef<H>"),
                "blob" => format!("<H as {root}__framework::Host>::Blob"),
                "s8" => "i8".into(),
                "s16" => "i16".into(),
                "s32" => "i32".into(),
                "s64" => "i64".into(),
                _ => name.clone(),
            },
            ValueType::Named(id) => {
                let ty = &self.types[id];
                format!("{root}{}{}", ty.path, if ty.host { "<H>" } else { "" })
            }
            ValueType::List(inner) => format!("::std::vec::Vec<{}>", self.rust_type(inner, depth)),
            ValueType::Option(inner) => {
                format!("::core::option::Option<{}>", self.rust_type(inner, depth))
            }
            ValueType::Tuple(values) if self.sdk && values.is_empty() => {
                "::framework_sdk::TupleUnit".into()
            }
            ValueType::Tuple(values) => format!(
                "({})",
                values
                    .iter()
                    .map(|v| format!("{},", self.rust_type(v, depth)))
                    .collect::<Vec<_>>()
                    .join("")
            ),
            ValueType::Result { ok, error } => format!(
                "::core::result::Result<{}, {}>",
                ok.as_ref()
                    .map(|v| self.rust_type(v, depth))
                    .unwrap_or_else(|| "()".into()),
                error
                    .as_ref()
                    .map(|v| self.rust_type(v, depth))
                    .unwrap_or_else(|| "()".into())
            ),
            ValueType::Stream(inner) => format!(
                "<H as {root}__framework::Host>::Stream<{}>",
                self.rust_type(inner, depth)
            ),
            ValueType::BehaviourRef(id) | ValueType::ServiceRef(id) => {
                let kind = if matches!(value, ValueType::BehaviourRef(_)) {
                    "BehaviourRef"
                } else {
                    "ServiceRef"
                };
                format!(
                    "{root}__framework::{kind}<H, {root}{}::Type>",
                    self.declarations[id]
                )
            }
        }
    }

    fn callables(&self, out: &mut String, declaration: &CanonicalDeclaration) {
        let support = "super::super::__framework";
        let context = match declaration.kind {
            DeclarationKind::Behaviour => "H::BehaviourContext",
            DeclarationKind::Service => "H::ServiceContext",
            _ => "C",
        };
        let (name, generics) = if declaration.kind == DeclarationKind::Interface {
            ("Calls", format!("<H: {support}::Host, C>"))
        } else {
            ("Implementation", format!("<H: {support}::Host>"))
        };
        let parents = declaration
            .implements
            .iter()
            .map(|id| {
                format!(
                    "super::super::{}::Calls<H, {context}>",
                    self.declarations[id]
                )
            })
            .collect::<Vec<_>>()
            .join(" + ");
        writeln!(
            out,
            "pub trait {name}{generics} {} {{",
            if parents.is_empty() {
                String::new()
            } else {
                format!(": {parents}")
            }
        )
        .expect("string write");
        for member in &declaration.members {
            if let MemberKind::Function { parameters, result } = &member.definition {
                write!(
                    out,
                    "fn {}(__context: {context}",
                    names::snake(&member.name)
                )
                .expect("string write");
                for parameter in parameters {
                    write!(
                        out,
                        ", {}: {}",
                        names::snake(&parameter.name),
                        self.rust_type(&parameter.value, 2)
                    )
                    .expect("string write");
                }
                let result = result
                    .as_ref()
                    .map(|v| self.rust_type(v, 2))
                    .unwrap_or_else(|| "()".into());
                writeln!(out, ") -> impl ::core::future::Future<Output = ::core::result::Result<{result}, H::Error>>{};", if self.sdk { " + ::core::marker::Send" } else { "" }).expect("string write");
            }
        }
        out.push_str("}\n");
    }

    fn events(&self, out: &mut String, declaration: &CanonicalDeclaration, fingerprint: &str) {
        let events: Vec<_> = declaration
            .members
            .iter()
            .filter(|m| matches!(m.definition, MemberKind::Event { .. }))
            .collect();
        if events.is_empty() {
            return;
        }
        let event_names = names::allocate(
            events
                .iter()
                .map(|m| (m.name.clone(), names::camel(&m.name))),
            &["Self"],
            true,
        );
        out.push_str("pub mod events {\n");
        for member in events {
            let name = &event_names[&member.name];
            let MemberKind::Event { payload } = &member.definition else {
                unreachable!("event")
            };
            writeln!(
                out,
                "#[derive(Debug, Clone, Copy, PartialEq, Eq)]\npub struct {name};"
            )
            .expect("string write");
            self.identity(
                out,
                name,
                false,
                &format!("{}/{}", declaration.id, member.name),
                fingerprint,
                3,
            );
            writeln!(out, "impl<H: super::super::super::__framework::Host> super::super::super::__framework::Event<H> for {name} {{ type Owner = super::Type; type Payload = {}; const NAME: &'static str = {:?}; }}", self.rust_type(payload, 3), member.name).expect("string write");
        }
        out.push_str("}\n");
    }
}
