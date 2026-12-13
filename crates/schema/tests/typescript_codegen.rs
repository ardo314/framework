use framework_schema::{SchemaSource, compile_packages, generate_typescript};

#[test]
fn typescript_generation_preserves_exact_versions_and_deterministic_names() {
    let first = "// private source comment\npackage foo-bar:baz@1.0.0; interface class { type value = u64; type value2 = u32; record methods { set: u64 } }";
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
    assert!(generated.contains("namespace class_ {"));
    assert!(generated.contains("class Value3 extends _fw.ValueBinding"));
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
        "package a:b@1.0.0; interface base { type events = u64; type events2 = u32; changed: event<events>; } interface left implements base; interface right implements base; service worker implements left, right;"
    }]).unwrap();
    let generated = generate_typescript(&packages);
    assert_eq!(
        generated
            .matches("export const Changed = new _fw.EventBinding<")
            .count(),
        4
    );
    assert!(generated.contains("class Events3 extends _fw.ValueBinding"));
    assert!(generated.contains("class Events2 extends _fw.ValueBinding"));
    assert!(generated.contains("export namespace Events {"));
    assert!(generated.contains("new _fw.EventBinding<a_b_v1_0_0.base.Events3>"));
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
        text: "package a:b@1.0.0; interface values { type channel = stream<u64>; variant choice { empty, active(channel) } record packet { values: list<tuple<option<channel>, result<choice, string>>> } } interface base { use values.{packet}; wrapped: func(value: packet) -> packet; ordinary: func() -> u64; } interface left implements base; interface right implements base; service worker implements left, right;",
    }]).unwrap();
    let generated = generate_typescript(&packages);
    assert!(generated.contains("readonly value: _fw.Stream<bigint>"));
    assert!(
        generated
            .contains("context: _fw.GeneratedStreamCallContext, arg0: a_b_v1_0_0.values.Packet")
    );
    assert!(generated.contains("readonly ordinary: (this: void, context: _fw.CallContext)"));
    assert_eq!(generated.matches("wrapped(arg0:").count(), 1);
    assert!(generated.contains("return this._start<a_b_v1_0_0.values.Packet>"));
    assert!(generated.contains("async ordinary(options: _fw.InvokeOptions = {}): Promise<bigint>"));
}
