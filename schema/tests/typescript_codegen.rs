use framework_schema::{
    SchemaSource, TypeScriptPackageError, compile_packages, generate_typescript,
    generate_typescript_distribution,
};
use std::path::Path;

#[test]
fn typescript_generation_preserves_exact_versions_and_deterministic_names() {
    let first = "// private source comment\npackage foo-bar:baz@1.0.0; type value = u64;\ntype value2 = u32;\nrecord methods { set: u64 }";
    let second = "package foo:bar-baz@1.0.0; component counter { encode: u64, encode2: u64, constructor: u8, set: u64, set2: u64 }";
    let third = "package foo:bar-baz@2.0.0; component counter { from: u32 }";
    let sources: Vec<_> = [first, second, third]
        .iter()
        .map(|text| SchemaSource {
            name: "names",
            text,
        })
        .collect();
    let packages = compile_packages(&sources).unwrap();
    let generated = generate_typescript(&packages);
    let reversed: Vec<_> = sources.into_iter().rev().collect();
    assert_eq!(
        generated,
        generate_typescript(&compile_packages(&reversed).unwrap())
    );
    assert!(!generated.contains('\r'));
    assert!(!generated.contains("private source comment"));
    assert!(generated.contains("namespace foo_bar_baz_v1_0_0 {"));
    assert!(generated.contains("namespace foo_bar_baz_v1_0_0_2 {"));
    assert!(generated.contains("namespace foo_bar_baz_v2_0_0 {"));
    assert!(generated.contains("namespace methods {"));
    assert!(generated.contains("class Value2 extends _fw.ValueBinding"));
    assert!(generated.contains("readonly encode3: bigint"));
    assert!(generated.contains("readonly encode2: bigint"));
    assert!(generated.contains("class Value extends _fw.ComponentBinding"));
    assert!(generated.contains("readonly set3: bigint"));
    assert!(generated.contains("readonly set2: bigint"));
    assert!(generated.contains("readonly set: bigint"));
    for package in packages.packages() {
        assert!(generated.contains(package.fingerprint()));
    }
}

#[test]
fn executable_contract_tables_are_used_and_relationship_only_modules_omit_them() {
    let packages = compile_packages(&[SchemaSource {
        name: "empty",
        text: "package a:b@1.0.0; system processing; relationship parent;",
    }])
    .unwrap();
    let generated = generate_typescript(&packages);
    assert!(generated.contains("export const SCHEMAS"));
    assert!(generated.contains("a:b@1.0.0/processing"));
    assert!(generated.contains("new _fw.ExecutableContract<Implementation>(_BINDINGS"));
    let packages = compile_packages(&[SchemaSource {
        name: "relationship",
        text: "package a:b@1.0.0; relationship parent;",
    }])
    .unwrap();
    assert!(!generate_typescript(&packages).contains("const _BINDINGS"));
}

#[test]
fn event_helpers_follow_diamonds_and_reserve_the_events_namespace() {
    let packages = compile_packages(&[SchemaSource { name: "events", text:
        "package a:b@1.0.0; type events = u64;\ntype events2 = u32;\ninterface base {   changed: event<events>; } interface left implements base; interface right implements base; service worker implements left, right;"
    }]).unwrap();
    let generated = generate_typescript(&packages);
    assert_eq!(
        generated
            .matches("export const Changed = new _fw.EventBinding<")
            .count(),
        4
    );
    assert!(generated.contains("class Events extends _fw.ValueBinding"));
    assert!(generated.contains("class Events2 extends _fw.ValueBinding"));
    assert!(generated.contains("export namespace Events {"));
    assert!(generated.contains("new _fw.EventBinding<a_b_v1_0_0.events.Events>"));
    let only = compile_packages(&[SchemaSource {
        name: "events-only",
        text: "package a:b@1.0.0; interface base { changed: event<u64>; }",
    }])
    .unwrap();
    assert!(generate_typescript(&only).contains("const _BINDINGS = new _fw.Bindings"));
}

#[test]
fn stream_methods_follow_named_containers_without_changing_ordinary_methods() {
    let packages = compile_packages(&[SchemaSource {
        name: "streams",
        text: "package a:b@1.0.0; type channel = stream<u64>;\nvariant choice { empty, active(channel) }\nrecord packet { values: list<tuple<option<channel>, result<choice, string>>> } interface base {  wrapped: func(value: packet) -> packet; ordinary: func() -> u64; } interface left implements base; interface right implements base; service worker implements left, right;",
    }]).unwrap();
    let generated = generate_typescript(&packages);
    assert!(generated.contains("readonly value: _fw.Stream<bigint>"));
    assert!(
        generated.contains("context: _fw.StreamingServiceContext, arg0: a_b_v1_0_0.packet.Packet")
    );
    assert!(generated.contains("readonly ordinary: (this: void, context: _fw.ServiceContext)"));
    assert_eq!(generated.matches("wrapped(arg0:").count(), 1);
    assert!(generated.contains("return this._start<a_b_v1_0_0.packet.Packet>"));
    assert!(generated.contains("async ordinary(options: _fw.InvokeOptions = {}): Promise<bigint>"));
}

#[test]
fn independent_typescript_distributions_reexport_diamonds_and_pin_direct_dependencies() {
    let sources = [
        "package a:leaf@1.0.0; record reading { value: u8 } interface sensor { read: func() -> reading; }",
        "package a:left@1.0.0; use a:leaf@1.0.0{sensor}; interface left implements sensor;",
        "package a:right@1.0.0; use a:leaf@1.0.0{sensor}; interface right implements sensor;",
        "package a:device@1.0.0; use a:left@1.0.0{left}; use a:right@1.0.0{right}; behaviour device implements left, right;",
    ].map(|text| SchemaSource { name: "diamond", text });
    let packages = compile_packages(&sources).unwrap();
    let files = generate_typescript_distribution(&packages, "a:device@1.0.0").unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(&files[Path::new("package.json")]).unwrap();
    assert_eq!(manifest["dependencies"].as_object().unwrap().len(), 3);
    assert_eq!(manifest["dependencies"]["@a/left"], "1.0.0");
    assert_eq!(manifest["dependencies"]["@a/right"], "1.0.0");
    let bindings = &files[Path::new("src/bindings.ts")];
    assert_eq!(bindings.matches("export import a_leaf_v1_0_0 =").count(), 1);
    assert!(!bindings.contains("export namespace a_leaf_v1_0_0 {"));
    assert!(bindings.contains("[_dependency_0, _dependency_1]"));
    assert!(bindings.contains("a_leaf_v1_0_0.reading.Reading"));
    let reversed = [sources[3], sources[2], sources[1], sources[0]];
    assert_eq!(
        files,
        generate_typescript_distribution(&compile_packages(&reversed).unwrap(), "a:device@1.0.0")
            .unwrap()
    );
}

#[test]
fn independent_typescript_distributions_alias_coexisting_versions_and_reject_unpinnable_versions() {
    let sources = [
        "package a:camera@1.0.0; type reading = u8;",
        "package a:camera@2.0.0-rc.1; type reading = u16;",
        "package a:device@1.0.0; use a:camera@1.0.0{reading as old}; use a:camera@2.0.0-rc.1{reading as new}; record both { first: old, second: new }",
    ].map(|text| SchemaSource { name: "versions", text });
    let packages = compile_packages(&sources).unwrap();
    let files = generate_typescript_distribution(&packages, "a:device@1.0.0").unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(&files[Path::new("package.json")]).unwrap();
    assert_eq!(manifest["dependencies"]["@a/camera"], "1.0.0");
    assert_eq!(
        manifest["dependencies"]["@a/camera_2"],
        "npm:@a/camera@2.0.0-rc.1"
    );
    assert!(files[Path::new("src/bindings.ts")].contains("from \"@a/camera_2\""));
    for version in ["1.0.0+build", "9007199254740992.0.0"] {
        let identity = format!("a:camera@{version}");
        let source = format!("package {identity}; type reading = u8;");
        let packages = compile_packages(&[SchemaSource {
            name: "unsupported",
            text: &source,
        }])
        .unwrap();
        assert!(matches!(
            generate_typescript_distribution(&packages, &identity),
            Err(TypeScriptPackageError::UnsupportedVersion(_))
        ));
    }
}
