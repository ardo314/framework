use std::fmt::Write as _;

use framework_schema::{DeclarationKind, MemberKind, ValueType, compile};

const SENSOR: &str = include_str!("../../../examples/schemas/sensors.framework");

#[test]
fn compiles_handoff_and_resolves_imports_contracts_and_references() {
    let compiled = compile(SENSOR).unwrap();
    let schema = compiled.schema();
    assert_eq!(schema.package, "robotics:sensors@1.0.0");
    assert_eq!(schema.declarations.len(), 11);
    let component = schema
        .declarations
        .iter()
        .find(|d| d.name == "simulated-color")
        .unwrap();
    assert_eq!(component.kind, DeclarationKind::Component);
    assert!(
        matches!(&component.members[0].definition, MemberKind::Field { value: ValueType::Named(id) }
        if id == "robotics:sensors@1.0.0/types/color")
    );
    let behaviour = schema
        .declarations
        .iter()
        .find(|d| d.name == "hardware-color-sensor")
        .unwrap();
    assert_eq!(
        behaviour.implements,
        ["robotics:sensors@1.0.0/color-sensor"]
    );
}

#[test]
fn supports_value_algebra_aliases_and_callable_references() {
    let source = r#"
        package test:values@2.3.4-beta.1+build;
        interface base { call: func(); }
        behaviour concrete implements base;
        service storage implements base;
        interface values {
            flags permissions { read, write }
            variant item { empty, color(tuple<f32, f32, f32>) }
            type items = list<option<item>>;
            record config {
                entity: entity-ref,
                sensor: behaviour-ref<base>,
                concrete: behaviour-ref<concrete>,
                storage: service-ref<storage>,
                fallback: service-ref<base>,
                data: blob,
            }
            test: func(items: items) -> result<_, string>;
            nothing: func() -> result;
            empty-error: func() -> result<u8, _>;
        }
        component stored {
            use values.{config as settings};
            settings: settings,
        }
    "#;
    let json = compile(source).unwrap().to_json().unwrap();
    let artifact: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(artifact["format"], "framework-schema-local-v0.1");
    assert!(json.contains("test:values@2.3.4-beta.1+build/values/config"));
    assert!(json.contains("test:values@2.3.4-beta.1+build/concrete"));
    assert!(!json.contains("span"));
}

#[test]
fn accepts_diamond_inheritance_but_rejects_unrelated_collisions() {
    compile("package a:b@1.0.0; interface a { run: func(); } interface b implements a; interface c implements a; interface d implements b, c;").unwrap();
    let error = compile("package a:b@1.0.0; interface a { run: func(); } interface b { run: func(); } interface c implements a, b;").unwrap_err();
    assert!(error.message.contains("collision"));
}

#[test]
fn declaration_order_whitespace_and_import_order_do_not_change_artifact() {
    let first = "package a:b@1.0.0; interface types { enum b { one, two } record a { z: u8, a: string } } component c { use types.{a,b}; value: a }";
    let second = "/* outer /* nested */ */ package a:b@1.0.0;\n component c { use types.{b,a}; value: a, } // comment\n interface types { record a { z: u8, a: string, } enum b { one, two, } }";
    assert_eq!(
        compile(first).unwrap().to_json().unwrap(),
        compile(second).unwrap().to_json().unwrap()
    );
}

#[test]
fn preserves_field_and_case_order() {
    let source = "package a:b@1.0.0; interface types { record r { z: u8, a: u8 } enum e { z, a } } component c { z: u8, a: u8 }";
    let compiled = compile(source).unwrap();
    assert_eq!(compiled.schema().declarations[0].members[0].name, "z");
    let declaration = &compiled.schema().declarations[1];
    let MemberKind::Enum { cases } = &declaration.members[0].definition else {
        panic!("expected enum")
    };
    assert_eq!(cases, &["z", "a"]);
    let MemberKind::Record { fields } = &declaration.members[1].definition else {
        panic!("expected record")
    };
    assert_eq!(
        fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
        ["z", "a"]
    );
}

#[test]
fn rejects_invalid_semantics_and_syntax_without_panicking() {
    let cases = [
        ("package a:b@1;", "version"),
        ("package a:b@1.0.0; component A;", "kebab-case"),
        (
            "package a:b@1.0.0; component a; component a;",
            "duplicate declaration",
        ),
        (
            "package a:b@1.0.0; component a { x: u8, x: u8 }",
            "duplicate member",
        ),
        (
            "package a:b@1.0.0; component a { x: missing }",
            "unknown value type",
        ),
        (
            "package a:b@1.0.0; interface a { use missing.{x}; }",
            "unknown type interface",
        ),
        (
            "package a:b@1.0.0; interface a { run: func(); } component b { use a.{run}; }",
            "unknown imported value type",
        ),
        (
            "package a:b@1.0.0; interface a { record x {} } component b { use a.{x as u8}; }",
            "reserved name",
        ),
        (
            "package a:b@1.0.0; interface a { record x {} } component b { use a.{x,x}; }",
            "conflicts",
        ),
        (
            "package a:b@1.0.0; interface a implements b; interface b implements a;",
            "inheritance cycle",
        ),
        (
            "package a:b@1.0.0; component a; behaviour b implements a;",
            "not an interface",
        ),
        (
            "package a:b@1.0.0; component a implements missing;",
            "only interfaces",
        ),
        (
            "package a:b@1.0.0; interface a { type x = y; type y = x; }",
            "recursive value type",
        ),
        (
            "package a:b@1.0.0; interface a { record x { child: list<x> } }",
            "recursive value type",
        ),
        (
            "package a:b@1.0.0; interface a { type x = tuple<stream<u8>, x>; }",
            "recursive value type",
        ),
        (
            "package a:b@1.0.0; interface a { enum x { a, a } }",
            "duplicate field",
        ),
        (
            "package a:b@1.0.0; interface a { enum x {} }",
            "at least one case",
        ),
        (
            "package a:b@1.0.0; interface a { variant x {} }",
            "at least one case",
        ),
        (
            "package a:b@1.0.0; interface a { f: func(x: u8, x: u8); }",
            "duplicate field",
        ),
        (
            "package a:b@1.0.0; interface a { record u8 {} }",
            "reserved type",
        ),
        (
            "package a:b@1.0.0; service a; component b { r: behaviour-ref<a> }",
            "wrong declaration kind",
        ),
        (
            "package a:b@1.0.0; behaviour a; component b { r: service-ref<a> }",
            "wrong declaration kind",
        ),
        (
            "package a:b@1.0.0; component a { r: behaviour-ref<missing> }",
            "unknown callable",
        ),
        (
            "package a:b@1.0.0; interface a { use other:package/types@1.0.0.{x}; }",
            "cross-package",
        ),
        (
            "package a:b@1.0.0; system a { run: func(); }",
            "not allowed",
        ),
        (
            "package a:b@1.0.0; behaviour a { record x {} }",
            "not allowed",
        ),
        (
            "package a:b@1.0.0; interface a { use a.{}; }",
            "at least one",
        ),
        ("package a:b@1.0.0; /* unfinished", "unterminated"),
        ("package a:b@1.0.0; component a { x: u8", "expected"),
        ("package a:b@1.0.0; ?", "unexpected character"),
        (
            "package a:b@1.0.0; interface a implements a, a;",
            "duplicate implemented",
        ),
        (
            "package a:b@1.0.0; interface a { f: func(); } interface b implements a { f: func(); }",
            "shadows",
        ),
    ];
    for (source, expected) in cases {
        let error = compile(source).expect_err(source);
        assert!(
            error.message.contains(expected),
            "{source}: {error}; expected {expected}"
        );
        assert!(error.span.line > 0);
        assert!(error.span.column > 0);
    }
}

#[test]
fn rejects_transitive_streams_in_state_and_events_but_allows_function_streams() {
    for suffix in [
        "component state { use types.{outer}; x: outer }",
        "interface events { use types.{outer}; changed: event<outer>; }",
    ] {
        let source = format!(
            "package a:b@1.0.0; interface types {{ type inner = stream<u8>; record outer {{ value: list<inner> }} }} {suffix}"
        );
        assert!(
            compile(&source)
                .unwrap_err()
                .message
                .contains("streams are not allowed")
        );
    }
    compile("package a:b@1.0.0; interface a { f: func(input: stream<u8>) -> stream<u8>; }")
        .unwrap();
}

#[test]
fn reports_unicode_comment_and_crlf_locations() {
    let error =
        compile("// comment: ü 🚀\r\npackage a:b@1.0.0;\r\ncomponent a {\r\n  x: missing\r\n}")
            .unwrap_err();
    // The diagnostic identifies the component member's start.
    assert_eq!((error.span.line, error.span.column), (4, 3));
    assert_eq!(
        error.span.offset,
        "// comment: ü 🚀\r\npackage a:b@1.0.0;\r\ncomponent a {\r\n  ".len()
    );
}

#[test]
fn bounds_deep_type_input_and_handles_long_alias_graph_iteratively() {
    let nested = format!("{}u8{}", "list<".repeat(200), ">".repeat(200));
    let source = format!("package a:b@1.0.0; component a {{ x: {nested} }}");
    assert!(compile(&source).unwrap_err().message.contains("nesting"));
    // Use kebab words beginning with letters, including numeric suffixes.
    let mut aliases = String::new();
    for i in 0..2000 {
        write!(&mut aliases, "type t{i} = t{};", i + 1).unwrap();
    }
    let source = format!("package a:b@1.0.0; interface a {{ {aliases} type t2000 = u8; }}");
    compile(&source).unwrap();
}

#[test]
fn every_truncated_example_is_either_valid_or_a_diagnostic() {
    // Exercises all parser EOF paths, not just a single missing brace.
    for (offset, _) in SENSOR.char_indices() {
        let _ = compile(&SENSOR[..offset]);
    }
}
