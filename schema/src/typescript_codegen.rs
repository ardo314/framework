use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    path::Path,
};

use crate::{
    CompiledPackages, DeclarationKind, MemberKind, ValueType,
    native_package::NativePackageIdentity, rust_names,
};

const SDK_PACKAGE: &str = "@framework/world-sdk";
const SDK_VERSION: &str = "0.1.0";

/// A schema graph cannot be represented by independent npm packages.
#[derive(Debug, thiserror::Error)]
pub enum TypeScriptPackageError {
    #[error("root schema package `{0}` not found")]
    MissingRoot(String),
    #[error("schema package `{0}` conflicts with the Framework TypeScript SDK package name")]
    ReservedName(String),
    #[error("npm package name is too long: `{0}`")]
    InvalidName(String),
    #[error("schema package `{0}` has a version that npm cannot pin exactly")]
    UnsupportedVersion(String),
}

fn npm_name(identity: &str) -> String {
    let identity = NativePackageIdentity::from_compiled(identity);
    format!("@{}/{}", identity.namespace, identity.name)
}

fn validate_graph(packages: &CompiledPackages) -> Result<(), TypeScriptPackageError> {
    const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
    for package in packages.packages() {
        let identity = &package.schema().package;
        let name = npm_name(identity);
        if name == SDK_PACKAGE {
            return Err(TypeScriptPackageError::ReservedName(identity.clone()));
        }
        if name.len() > 214 {
            return Err(TypeScriptPackageError::InvalidName(name));
        }
        let exact = NativePackageIdentity::from_compiled(identity).version;
        let version = semver::Version::parse(exact).expect("compiled version");
        // npm's version resolver uses JavaScript safe integer components and
        // ignores SemVer build metadata when matching exact requirements.
        let oversized_prerelease = version.pre.as_str().split('.').any(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part
                    .parse::<u64>()
                    .map_or(true, |number| number > MAX_SAFE_INTEGER)
        });
        if !version.build.is_empty()
            || exact.len() > 256
            || oversized_prerelease
            || [version.major, version.minor, version.patch]
                .into_iter()
                .any(|number| number > MAX_SAFE_INTEGER)
        {
            return Err(TypeScriptPackageError::UnsupportedVersion(identity.clone()));
        }
    }
    Ok(())
}

fn dependency_aliases(
    package: &crate::CompiledPackage,
) -> Result<BTreeMap<String, String>, TypeScriptPackageError> {
    let aliases = rust_names::allocate(
        package
            .schema()
            .dependencies
            .iter()
            .map(|dependency| (dependency.package.clone(), npm_name(&dependency.package))),
        &[SDK_PACKAGE],
        false,
    );
    if let Some(alias) = aliases.values().find(|alias| alias.len() > 214) {
        return Err(TypeScriptPackageError::InvalidName(alias.clone()));
    }
    Ok(aliases)
}

/// Generates a TypeScript ESM module of typed values and exact local contracts.
///
/// The complete linked input becomes one module. Its top-level await verifies canonical
/// reflection before exposing value, component and callable contracts.
pub fn generate_typescript(packages: &CompiledPackages) -> String {
    generate(packages, None, None)
}

/// Generate editable native handler objects for one root package.
pub fn scaffold_typescript(packages: &CompiledPackages, root: &str) -> String {
    generate(packages, Some(root), None)
}

/// Generate editable handlers importing the independent root npm package.
pub fn scaffold_typescript_package(
    packages: &CompiledPackages,
    root: &str,
) -> Result<String, TypeScriptPackageError> {
    let closure = packages
        .dependency_closure(root)
        .ok_or_else(|| TypeScriptPackageError::MissingRoot(root.into()))?;
    validate_graph(&closure)?;
    let aliases = dependency_aliases(closure.package(root).expect("selected root"))?;
    Ok(generate(&closure, Some(root), Some((root, &aliases))))
}

fn declaration_names(
    package: &crate::CompiledPackage,
    reserved: &[&str],
) -> BTreeMap<String, String> {
    rust_names::allocate(
        package
            .schema()
            .declarations
            .iter()
            .map(|d| (d.id.clone(), identifier(&d.name))),
        reserved,
        false,
    )
}

/// Generate an ESM package source tree with a direct root-package API.
pub fn generate_typescript_package(
    packages: &CompiledPackages,
    root: &str,
) -> Result<crate::PackageSources, TypeScriptPackageError> {
    let packages = packages
        .dependency_closure(root)
        .ok_or_else(|| TypeScriptPackageError::MissingRoot(root.into()))?;
    validate_graph(&packages)?;
    let package = packages.package(root).expect("selected root");
    let aliases = dependency_aliases(package)?;
    Ok(package_sources(&packages, root, &aliases))
}

/// Generate a complete npm distribution with exact direct schema dependencies.
pub fn generate_typescript_distribution(
    packages: &CompiledPackages,
    root: &str,
) -> Result<crate::DistributionFiles, TypeScriptPackageError> {
    let packages = packages
        .dependency_closure(root)
        .ok_or_else(|| TypeScriptPackageError::MissingRoot(root.into()))?;
    validate_graph(&packages)?;
    let package = packages.package(root).expect("selected root");
    let aliases = dependency_aliases(package)?;
    let sources = package_sources(&packages, root, &aliases);
    let version = NativePackageIdentity::from_compiled(root).version;
    let mut dependencies = BTreeMap::from([(SDK_PACKAGE.to_owned(), SDK_VERSION.to_owned())]);
    for dependency in &package.schema().dependencies {
        let name = npm_name(&dependency.package);
        let version = NativePackageIdentity::from_compiled(&dependency.package).version;
        let alias = &aliases[&dependency.package];
        let requirement = if *alias == name {
            version.into()
        } else {
            format!("npm:{name}@{version}")
        };
        dependencies.insert(alias.clone(), requirement);
    }
    let manifest = serde_json::json!({
        "_frameworkGenerated": "framework-schema",
        "name": npm_name(root),
        "version": version,
        "description": format!("Typed Framework bindings for {root}"),
        "type": "module",
        "exports": { ".": "./dist/index.js" },
        "types": "./dist/index.d.ts",
        "files": ["dist"],
        "engines": { "node": ">=22" },
        "scripts": { "build": "tsc -p tsconfig.json", "prepack": "npm run build" },
        "dependencies": dependencies,
        "devDependencies": { "typescript": "7.0.2" }
    });
    let config = serde_json::json!({ "compilerOptions": {
        "target": "ES2022", "module": "NodeNext", "moduleResolution": "NodeNext",
        "lib": ["ES2022", "ESNext.Disposable", "DOM"], "types": [], "strict": true,
        "skipLibCheck": true, "noUncheckedIndexedAccess": true, "exactOptionalPropertyTypes": true,
        "noUnusedLocals": true, "noUnusedParameters": true, "verbatimModuleSyntax": true,
        "declaration": true, "noEmitOnError": true, "rootDir": "src", "outDir": "dist",
        "forceConsistentCasingInFileNames": true
    }, "include": ["src/**/*.ts"] });
    let mut files = crate::DistributionFiles::from([
        (
            "package.json".into(),
            format!(
                "{}\n",
                serde_json::to_string_pretty(&manifest).expect("manifest serialization")
            ),
        ),
        (
            "tsconfig.json".into(),
            format!(
                "// Generated by framework-schema. Do not edit.\n{}\n",
                serde_json::to_string_pretty(&config).expect("config serialization")
            ),
        ),
    ]);
    files.extend(
        sources
            .into_iter()
            .map(|(name, source)| (Path::new("src").join(name), source)),
    );
    Ok(files)
}

fn package_sources(
    packages: &CompiledPackages,
    root: &str,
    aliases: &BTreeMap<String, String>,
) -> crate::PackageSources {
    let package = packages.package(root).expect("selected root");
    let namespaces =
        crate::codegen_methods::package_names(packages, &["SCHEMAS", "_BINDINGS", "_fw"], false);
    let mut reserved: Vec<_> = namespaces.values().map(String::as_str).collect();
    reserved.extend(["TYPE_ID", "PACKAGE_FINGERPRINT"]);
    let names = declaration_names(package, &reserved);
    let exports = rust_names::allocate(
        names.iter().map(|(id, name)| (id.clone(), name.clone())),
        &[
            "linked",
            "SCHEMAS",
            "SCHEMA_SOURCES",
            "BINDINGS",
            "PACKAGE_ID",
            "PACKAGE_FINGERPRINT",
        ],
        false,
    );
    let mut entry = String::from(
        "// Generated by framework-schema. Do not edit.\nexport * as linked from \"./bindings.js\";\nexport { SCHEMAS, SCHEMA_SOURCES, BINDINGS } from \"./bindings.js\";\n",
    );
    writeln!(
        entry,
        "import {{ {} as _root }} from \"./bindings.js\";",
        namespaces[root]
    )
    .unwrap();
    writeln!(entry, "export const PACKAGE_ID = {};\nexport const PACKAGE_FINGERPRINT = _root.PACKAGE_FINGERPRINT;", literal(root)).unwrap();
    for (id, name) in names {
        writeln!(entry, "export import {} = _root.{name};", exports[&id]).unwrap();
    }
    BTreeMap::from([
        ("index.ts", entry),
        (
            "bindings.ts",
            generate(packages, None, Some((root, aliases))),
        ),
    ])
}

fn generate(
    packages: &CompiledPackages,
    scaffold: Option<&str>,
    distribution: Option<(&str, &BTreeMap<String, String>)>,
) -> String {
    let graph: BTreeMap<_, _> = packages
        .packages()
        .iter()
        .flat_map(|p| p.schema().declarations.iter())
        .map(|d| (d.id.clone(), d.clone()))
        .collect();
    let package_names =
        crate::codegen_methods::package_names(packages, &["SCHEMAS", "_BINDINGS", "_fw"], false);
    let mut paths = BTreeMap::new();
    let mut declarations = BTreeMap::new();
    let mut members = BTreeMap::new();
    let mut reserved: Vec<_> = package_names.values().map(String::as_str).collect();
    reserved.extend(["TYPE_ID", "PACKAGE_FINGERPRINT"]);
    for package in packages.packages() {
        let names = if distribution.is_some_and(|(root, _)| package.schema().package != root) {
            // External declarations were named in their own package closure,
            // independent of extra namespace names in the importing graph.
            let closure = packages
                .dependency_closure(&package.schema().package)
                .expect("linked dependency");
            let namespaces = crate::codegen_methods::package_names(
                &closure,
                &["SCHEMAS", "_BINDINGS", "_fw"],
                false,
            );
            let mut reserved: Vec<_> = namespaces.values().map(String::as_str).collect();
            reserved.extend(["TYPE_ID", "PACKAGE_FINGERPRINT"]);
            declaration_names(package, &reserved)
        } else {
            declaration_names(package, &reserved)
        };
        for declaration in &package.schema().declarations {
            let path = format!(
                "{}.{}",
                package_names[&package.schema().package],
                names[&declaration.id]
            );
            let mut member_reserved = vec!["Value", "TYPE_ID", "PACKAGE_FINGERPRINT"];
            if matches!(
                declaration.kind,
                DeclarationKind::Behaviour | DeclarationKind::Service | DeclarationKind::System
            ) {
                member_reserved.extend(["Client", "Implementation", "CONTRACT"]);
            }
            if !crate::codegen_methods::events(declaration, &graph).is_empty() {
                member_reserved.push("Events");
            }
            let names = rust_names::allocate(
                declaration
                    .members
                    .iter()
                    .filter(|m| m.definition.is_value())
                    .map(|m| (m.name.clone(), rust_names::camel(&m.name))),
                &member_reserved,
                true,
            );
            for (name, mapped) in &names {
                paths.insert(
                    if declaration.kind == DeclarationKind::Type {
                        declaration.id.clone()
                    } else {
                        format!("{}/{name}", declaration.id)
                    },
                    format!("{path}.{mapped}"),
                );
            }
            declarations.insert(declaration.id.clone(), path);
            members.insert(declaration.id.clone(), names);
        }
    }
    if let Some(root) = scaffold {
        return scaffold_handlers(root, &graph, &declarations, distribution.is_some());
    }
    let mut output = String::from(
        "// Generated by framework-schema generate-typescript. Do not edit.\nimport * as _fw from \"@framework/world-sdk\";\n",
    );
    if let Some((root, aliases)) = distribution {
        let package = packages.package(root).expect("selected root");
        let mut imported = BTreeSet::new();
        let mut bindings = Vec::new();
        for (index, dependency) in package.schema().dependencies.iter().enumerate() {
            let alias = &aliases[&dependency.package];
            let binding = format!("_dependency_{index}");
            let linked = format!("_linked_{index}");
            // Import the registry from every direct dependency, and re-export
            // its namespaces through one path for each exact package identity.
            let closure = packages
                .dependency_closure(&dependency.package)
                .expect("linked dependency");
            let namespaces = crate::codegen_methods::package_names(
                &closure,
                &["SCHEMAS", "_BINDINGS", "_fw"],
                false,
            );
            let namespaces = namespaces
                .into_iter()
                .filter(|(identity, _)| imported.insert(identity.clone()))
                .collect::<Vec<_>>();
            if namespaces.is_empty() {
                writeln!(
                    output,
                    "import {{ BINDINGS as {binding} }} from {};",
                    literal(alias)
                )
                .unwrap();
            } else {
                writeln!(
                    output,
                    "import {{ BINDINGS as {binding}, linked as {linked} }} from {};",
                    literal(alias)
                )
                .unwrap();
                for (identity, original) in namespaces {
                    writeln!(
                        output,
                        "export import {} = {linked}.{original};",
                        package_names[&identity]
                    )
                    .unwrap();
                }
            }
            bindings.push(binding);
        }
        writeln!(output, "\nconst _BINDINGS = await _fw.Bindings.forPackage(\n  [{}, {}, new globalThis.TextEncoder().encode({})],\n  [{}],\n);\nexport const BINDINGS = _BINDINGS;\nexport const SCHEMAS = _BINDINGS.schemas;", literal(root), literal(package.fingerprint()), literal(std::str::from_utf8(package.canonical_bytes()).expect("canonical UTF-8")), bindings.join(", ")).unwrap();
    } else {
        output.push_str("\nexport const SCHEMAS = await _fw.Schemas.fromRows([\n");
        for package in packages.packages() {
            writeln!(
                output,
                "  [{}, {}, new globalThis.TextEncoder().encode({})],",
                literal(&package.schema().package),
                literal(package.fingerprint()),
                literal(std::str::from_utf8(package.canonical_bytes()).expect("canonical UTF-8"))
            )
            .unwrap();
        }
        output.push_str("]);\n");
        if packages.packages().iter().any(|p| {
            p.schema().declarations.iter().any(|d| {
                matches!(
                    d.kind,
                    DeclarationKind::Component
                        | DeclarationKind::Behaviour
                        | DeclarationKind::Service
                        | DeclarationKind::System
                ) || d.members.iter().any(|m| {
                    m.definition.is_value() || matches!(m.definition, MemberKind::Event { .. })
                })
            })
        }) {
            output.push_str("const _BINDINGS = new _fw.Bindings(SCHEMAS);\n");
        }
    }
    output.push('\n');
    output.push_str("export const SCHEMA_SOURCES = [\n");
    for package in packages.packages() {
        writeln!(
            output,
            "  [{}, {}, {}],",
            literal(&package.schema().package),
            literal(package.fingerprint()),
            literal(package.reflection_source())
        )
        .unwrap();
    }
    output.push_str("] as const;\n\n");
    let mut registrations = Vec::new();
    for package in packages
        .packages()
        .iter()
        .filter(|package| distribution.is_none_or(|(root, _)| package.schema().package == root))
    {
        writeln!(
            output,
            "export namespace {} {{",
            package_names[&package.schema().package]
        )
        .unwrap();
        writeln!(
            output,
            "  export const PACKAGE_FINGERPRINT = {};",
            literal(package.fingerprint())
        )
        .unwrap();
        for declaration in &package.schema().declarations {
            let path = &declarations[&declaration.id];
            let namespace = path.rsplit_once('.').expect("qualified declaration").1;
            writeln!(output, "  export namespace {namespace} {{\n    export const TYPE_ID = {};\n    export const PACKAGE_FINGERPRINT = {};", literal(&declaration.id), literal(package.fingerprint())).unwrap();
            if declaration.kind == DeclarationKind::Component {
                let fields: Vec<_> = declaration
                    .members
                    .iter()
                    .filter_map(|m| {
                        if let MemberKind::Field { value } = &m.definition {
                            Some((m.name.as_str(), value))
                        } else {
                            None
                        }
                    })
                    .collect();
                let (properties, mapping) = record_properties(&fields, &paths, true);
                emit_class(
                    &mut output,
                    "Value",
                    &declaration.id,
                    package.fingerprint(),
                    &properties,
                    true,
                );
                registrations.push((format!("{path}.Value"), mapping));
            }
            for member in &declaration.members {
                if !member.definition.is_value() {
                    continue;
                }
                let name = &members[&declaration.id][&member.name];
                let (properties, mapping) = match &member.definition {
                    MemberKind::Record { fields } => record_properties(
                        &fields
                            .iter()
                            .map(|f| (f.name.as_str(), &f.value))
                            .collect::<Vec<_>>(),
                        &paths,
                        false,
                    ),
                    MemberKind::Alias { value } => (
                        vec![("value".into(), annotation(value, &paths))],
                        "{}".into(),
                    ),
                    MemberKind::Enum { cases } => {
                        (vec![("value".into(), choices(cases))], "{}".into())
                    }
                    MemberKind::Flags { cases } => (
                        vec![("value".into(), format!("_fw.Flags<{}>", choices(cases)))],
                        "{}".into(),
                    ),
                    MemberKind::Variant { cases } => {
                        let union = cases
                            .iter()
                            .map(|c| {
                                format!(
                                    "{{ readonly case: {}; readonly value: {} }}",
                                    literal(&c.name),
                                    c.payload
                                        .as_ref()
                                        .map_or_else(|| "null".into(), |t| annotation(t, &paths))
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(" | ");
                        (vec![("value".into(), union)], "{}".into())
                    }
                    _ => unreachable!("filtered value member"),
                };
                emit_class(
                    &mut output,
                    name,
                    &declaration.id,
                    package.fingerprint(),
                    &properties,
                    false,
                );
                registrations.push((format!("{path}.{name}"), mapping));
            }
            emit_events(&mut output, declaration, &graph, &paths);
            if matches!(
                declaration.kind,
                DeclarationKind::Behaviour | DeclarationKind::Service | DeclarationKind::System
            ) {
                emit_executable(&mut output, declaration, &graph, &paths);
            }
            output.push_str("  }\n");
        }
        output.push_str("}\n\n");
    }
    for (path, mapping) in registrations {
        writeln!(output, "_BINDINGS.register({path}, data => new {path}(data as _fw.ConstructorFields<typeof {path}>), {mapping});").unwrap();
    }
    if distribution.is_some() {
        while output.ends_with("\n\n") {
            output.pop();
        }
    }
    output
}

fn literal(value: &str) -> String {
    serde_json::to_string(value).expect("string serialization")
}

fn identifier(name: &str) -> String {
    let name = name.replace('-', "_");
    match name.as_str() {
        "break" | "case" | "catch" | "class" | "const" | "continue" | "debugger" | "default"
        | "delete" | "do" | "else" | "enum" | "export" | "extends" | "false" | "finally"
        | "for" | "function" | "if" | "import" | "in" | "instanceof" | "new" | "null"
        | "return" | "super" | "switch" | "this" | "throw" | "true" | "try" | "typeof" | "var"
        | "void" | "while" | "with" | "yield" | "implements" | "interface" | "let" | "package"
        | "private" | "protected" | "public" | "static" | "await" | "arguments" | "eval" => {
            format!("{name}_")
        }
        _ => name,
    }
}

fn record_properties(
    fields: &[(&str, &ValueType)],
    paths: &BTreeMap<String, String>,
    component: bool,
) -> (Vec<(String, String)>, String) {
    let reserved: &[&str] = if component {
        &["constructor", "toDynamic", "encode", "set"]
    } else {
        &["constructor", "toDynamic", "encode"]
    };
    let names = rust_names::allocate(
        fields.iter().map(|(name, _)| {
            let pascal = rust_names::camel(name);
            let camel = format!("{}{}", pascal[..1].to_ascii_lowercase(), &pascal[1..]);
            ((*name).into(), camel)
        }),
        reserved,
        true,
    );
    let properties = fields
        .iter()
        .map(|(name, ty)| (names[*name].clone(), annotation(ty, paths)))
        .collect();
    let mapping = format!(
        "{{{}}}",
        fields
            .iter()
            .map(|(name, _)| format!("{}: {}", literal(name), literal(&names[*name])))
            .collect::<Vec<_>>()
            .join(", ")
    );
    (properties, mapping)
}

fn emit_class(
    output: &mut String,
    name: &str,
    id: &str,
    fingerprint: &str,
    properties: &[(String, String)],
    component: bool,
) {
    let base = if component {
        "ComponentBinding"
    } else {
        "ValueBinding"
    };
    writeln!(output, "    export class {name} extends _fw.{base} {{\n      static readonly TYPE_ID = {};\n      static readonly PACKAGE_FINGERPRINT = {};\n      static readonly _bindings = _BINDINGS;\n      declare private readonly __nominal: void;", literal(id), literal(fingerprint)).unwrap();
    for (property, ty) in properties {
        writeln!(output, "      declare readonly {property}: {ty};").unwrap();
    }
    let fields = properties
        .iter()
        .map(|(name, ty)| format!("readonly {name}: {ty}"))
        .collect::<Vec<_>>()
        .join("; ");
    let fields = if properties.is_empty() {
        "_fw.EmptyFields".into()
    } else {
        format!("{{ {fields} }}")
    };
    let names = properties
        .iter()
        .map(|(name, _)| literal(name))
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(output, "      constructor(fields: {fields}) {{\n        super();\n        _fw.initializeValue(this, fields, [{names}]);\n      }}\n      static fromDynamic(value: unknown, codec: _fw.ValueCodec): {name} {{ return _BINDINGS.fromDynamic({name}, value, codec); }}\n      static decode(codec: _fw.ValueCodec, data: _fw.Bytes): {name} {{ return _BINDINGS.decode({name}, codec, data); }}\n    }}").unwrap();
}

fn emit_executable(
    output: &mut String,
    declaration: &crate::CanonicalDeclaration,
    graph: &BTreeMap<String, crate::CanonicalDeclaration>,
    paths: &BTreeMap<String, String>,
) {
    let functions = crate::codegen_methods::functions(declaration, graph);
    let names = handler_names(functions.keys());
    if functions.is_empty() {
        output.push_str("    export type Implementation = _fw.EmptyFields;\n");
    } else {
        output.push_str("    export interface Implementation {\n");
    }
    for (name, (_, member)) in &functions {
        let MemberKind::Function { parameters, result } = &member.definition else {
            unreachable!("function")
        };
        let arguments = parameters
            .iter()
            .map(|p| annotation(&p.value, paths))
            .enumerate()
            .map(|(i, ty)| format!("arg{i}: {ty}"))
            .collect::<Vec<_>>()
            .join(", ");
        let arguments = if arguments.is_empty() {
            String::new()
        } else {
            format!(", {arguments}")
        };
        let context = match (
            declaration.kind,
            crate::codegen_methods::method_streaming(member, graph),
        ) {
            (DeclarationKind::Behaviour, true) => "StreamingBehaviourContext",
            (DeclarationKind::Behaviour, false) => "BehaviourContext",
            (_, true) => "StreamingServiceContext",
            (_, false) => "ServiceContext",
        };
        writeln!(output, "      readonly {}: (this: void, context: _fw.{context}{arguments}) => _fw.Awaitable<{}>;", names[name],
            result.as_ref().map_or_else(|| "undefined".into(), |r| annotation(r, paths))).unwrap();
    }
    if !functions.is_empty() {
        output.push_str("    }\n");
    }
    let mapping = functions
        .keys()
        .map(|name| format!("{}: {}", literal(name), literal(&names[name])))
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(output, "    export const CONTRACT = new _fw.ExecutableContract<Implementation>(_BINDINGS, TYPE_ID, PACKAGE_FINGERPRINT, {{{mapping}}});").unwrap();
    output.push_str("    export function bind(implementation: Implementation): _fw.PluginBinding { return CONTRACT.bindPlugin(implementation); }\n");
    output.push_str("    export abstract class Instance implements _fw.PluginImplementation {\n");
    writeln!(
        output,
        "      frameworkBinding(): _fw.PluginBinding {{ return CONTRACT.bindInstance({}); }}",
        if functions.is_empty() { "{}" } else { "this" }
    )
    .unwrap();
    for (name, (_, member)) in &functions {
        let MemberKind::Function { parameters, result } = &member.definition else {
            unreachable!("function")
        };
        let context = match (
            declaration.kind,
            crate::codegen_methods::method_streaming(member, graph),
        ) {
            (DeclarationKind::Behaviour, true) => "StreamingBehaviourContext",
            (DeclarationKind::Behaviour, false) => "BehaviourContext",
            (_, true) => "StreamingServiceContext",
            (_, false) => "ServiceContext",
        };
        write!(
            output,
            "      abstract {}(context: _fw.{context}",
            names[name]
        )
        .unwrap();
        for (index, parameter) in parameters.iter().enumerate() {
            write!(
                output,
                ", arg{index}: {}",
                annotation(&parameter.value, paths)
            )
            .unwrap();
        }
        writeln!(
            output,
            "): _fw.Awaitable<{}>;",
            result
                .as_ref()
                .map_or_else(|| "undefined".into(), |r| annotation(r, paths))
        )
        .unwrap();
    }
    output.push_str("    }\n");
    if declaration.kind == DeclarationKind::System {
        return;
    }
    output.push_str("    export class Client extends _fw.GeneratedCallable {\n");
    if declaration.kind == DeclarationKind::Behaviour {
        output.push_str("      constructor(world: _fw.World, entity: _fw.Entity) { super(world, CONTRACT, entity); }\n");
    } else {
        output.push_str("      constructor(world: _fw.World) { super(world, CONTRACT); }\n");
    }
    for (name, (_, member)) in &functions {
        let MemberKind::Function { parameters, result } = &member.definition else {
            unreachable!("function")
        };
        let arguments = parameters
            .iter()
            .enumerate()
            .map(|(i, p)| format!("arg{i}: {}", annotation(&p.value, paths)))
            .collect::<Vec<_>>()
            .join(", ");
        let prefix = if arguments.is_empty() {
            String::new()
        } else {
            format!("{arguments}, ")
        };
        let values = (0..parameters.len())
            .map(|i| format!("arg{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let result = result
            .as_ref()
            .map_or_else(|| "void".into(), |r| annotation(r, paths));
        if crate::codegen_methods::method_streaming(member, graph) {
            writeln!(output, "      {}({prefix}options: _fw.InvokeOptions = {{}}): _fw.GeneratedStreamCall<{result}> {{ return this._start<{result}>({}, [{values}], options); }}", names[name], literal(name)).unwrap();
        } else {
            writeln!(output, "      async {}({prefix}options: _fw.InvokeOptions = {{}}): Promise<{result}> {{ return await this._invoke({}, [{values}], options) as {result}; }}", names[name], literal(name)).unwrap();
        }
    }
    output.push_str("    }\n");
}

fn emit_events(
    output: &mut String,
    declaration: &crate::CanonicalDeclaration,
    graph: &BTreeMap<String, crate::CanonicalDeclaration>,
    paths: &BTreeMap<String, String>,
) {
    let events = crate::codegen_methods::events(declaration, graph);
    if events.is_empty() {
        return;
    }
    let names = rust_names::allocate(
        events
            .keys()
            .map(|name| (name.clone(), rust_names::camel(name))),
        &[],
        true,
    );
    output.push_str("    export namespace Events {\n");
    for (name, (_, member)) in events {
        let MemberKind::Event { payload } = &member.definition else {
            unreachable!("event")
        };
        writeln!(output, "      export const {} = new _fw.EventBinding<{}>(_BINDINGS, TYPE_ID, PACKAGE_FINGERPRINT, {});", names[&name], annotation(payload, paths), literal(&name)).unwrap();
    }
    output.push_str("    }\n");
}

fn choices(cases: &[String]) -> String {
    if cases.is_empty() {
        "never".into()
    } else {
        cases
            .iter()
            .map(|c| literal(c))
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

fn annotation(ty: &ValueType, paths: &BTreeMap<String, String>) -> String {
    match ty {
        ValueType::Primitive(name) => match name.as_str() {
            "bool" => "boolean",
            "u64" | "s64" => "bigint",
            "char" | "string" => "string",
            "entity-ref" => "_fw.Entity",
            "blob" => "_fw.Blob",
            _ => "number",
        }
        .into(),
        ValueType::Named(id) => paths[id].clone(),
        ValueType::List(inner) if matches!(inner.as_ref(), ValueType::Primitive(name) if name == "u8") => {
            "_fw.Bytes".into()
        }
        ValueType::List(inner) => format!("_fw.List<{}>", annotation(inner, paths)),
        ValueType::Tuple(values) => format!(
            "readonly [{}]",
            values
                .iter()
                .map(|t| annotation(t, paths))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ValueType::Option(inner) => format!("_fw.Some<{}> | null", annotation(inner, paths)),
        ValueType::Result { ok, error } => format!(
            "_fw.Result<{}, {}>",
            ok.as_ref()
                .map_or_else(|| "null".into(), |t| annotation(t, paths)),
            error
                .as_ref()
                .map_or_else(|| "null".into(), |t| annotation(t, paths))
        ),
        ValueType::BehaviourRef(_) => "_fw.Behaviour".into(),
        ValueType::ServiceRef(_) => "_fw.Service".into(),
        ValueType::Stream(inner) => format!("_fw.Stream<{}>", annotation(inner, paths)),
    }
}

fn handler_names<'a>(names: impl Iterator<Item = &'a String>) -> BTreeMap<String, String> {
    rust_names::allocate(
        names.map(|name| {
            let pascal = rust_names::camel(name);
            (
                name.clone(),
                format!("{}{}", pascal[..1].to_ascii_lowercase(), &pascal[1..]),
            )
        }),
        &[
            "constructor",
            "then",
            "_invoke",
            "_start",
            "frameworkBinding",
        ],
        true,
    )
}

fn scaffold_handlers(
    root: &str,
    graph: &BTreeMap<String, crate::CanonicalDeclaration>,
    declarations: &BTreeMap<String, String>,
    independent: bool,
) -> String {
    let mut out = String::from("import { PluginClient } from \"@framework/world-sdk/node\";\n");
    if independent {
        writeln!(
            out,
            "import {{ linked as bindings }} from {};",
            literal(&npm_name(root))
        )
        .unwrap();
    } else {
        out.push_str("import * as bindings from \"./bindings.js\";\n");
    }
    out.push_str("\nconst client = await PluginClient.fromEnv();\nconst world = await client.world();\nawait world.ensureSchema(bindings.SCHEMA_SOURCES);\n");
    for d in graph.values().filter(|d| {
        d.id.split_once('/').is_some_and(|(p, _)| p == root)
            && matches!(
                d.kind,
                DeclarationKind::Behaviour | DeclarationKind::Service | DeclarationKind::System
            )
    }) {
        let target = match d.kind {
            DeclarationKind::Behaviour => format!(
                "(await world.getOrCreateEntity({})).attachBehaviour",
                literal(&format!("{}/default", d.id))
            ),
            DeclarationKind::Service => "world.attachService".into(),
            DeclarationKind::System => "world.attachSystem".into(),
            _ => unreachable!("concrete executable"),
        };
        writeln!(
            out,
            "await {target}(new (class extends bindings.{}.Instance {{",
            declarations[&d.id]
        )
        .unwrap();
        let functions = crate::codegen_methods::functions(d, graph);
        let names = handler_names(functions.keys());
        for (wire, (_, member)) in functions {
            let MemberKind::Function { parameters, .. } = &member.definition else {
                unreachable!("function")
            };
            let mut args = String::new();
            for i in 0..parameters.len() {
                write!(
                    args,
                    ", _arg{i}: Parameters<bindings.{}.Instance[{}]>[{}]",
                    declarations[&d.id],
                    literal(&names[&wire]),
                    i + 1
                )
                .unwrap();
            }
            writeln!(
                out,
                "  async {}(_context: Parameters<bindings.{}.Instance[{}]>[0]{args}): Promise<Awaited<ReturnType<bindings.{}.Instance[{}]>>> {{ throw new Error(\"not implemented\"); }}",
                names[&wire], declarations[&d.id], literal(&names[&wire]), declarations[&d.id], literal(&names[&wire])
            )
            .unwrap();
        }
        out.push_str("})());\n");
    }
    out.push_str("await client.run();\n");
    out
}
