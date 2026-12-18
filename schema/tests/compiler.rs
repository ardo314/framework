use std::fmt::Write as _;

use framework_schema::{DeclarationKind, MemberKind, ValueType, compile};

const SENSOR: &str = include_str!("../../examples/schemas/sensors.framework");

#[test]
fn compiles_handoff_and_resolves_imports_contracts_and_references() {
    let compiled = compile(SENSOR).unwrap();
    let schema = compiled.schema();
    assert_eq!(schema.package, "examples:sensors@1.0.0");
    assert_eq!(schema.declarations.len(), 13);
    let component = schema
        .declarations
        .iter()
        .find(|d| d.name == "simulated-color")
        .unwrap();
    assert_eq!(component.kind, DeclarationKind::Component);
    assert!(
        matches!(&component.members[0].definition, MemberKind::Field { value: ValueType::Named(id) }
        if id == "examples:sensors@1.0.0/color")
    );
    let behaviour = schema
        .declarations
        .iter()
        .find(|d| d.name == "hardware-color-sensor")
        .unwrap();
    assert_eq!(
        behaviour.implements,
        ["examples:sensors@1.0.0/color-sensor"]
    );
}

#[test]
fn supports_value_algebra_aliases_and_callable_references() {
    let source = r#"
        package test:values@2.3.4-beta.1+build;
        use test:values@2.3.4-beta.1+build{config as settings};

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
        interface base { call: func(); }
        interface values {
            test: func(items: items) -> result<_, string>;
            nothing: func() -> result;
            empty-error: func() -> result<u8, _>;
        }
        behaviour concrete implements base;
        service storage implements base;
        component stored { settings: settings }
    "#;
    let json = compile(source).unwrap().to_json().unwrap();
    let artifact: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(artifact["format"], "framework-schema-local-v0.1");
    assert!(json.contains("test:values@2.3.4-beta.1+build/config"));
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
    let first = "package a:b@1.0.0; enum b { one, two }\nrecord a { z: u8, a: string } component c {  value: a }";
    let second = "/* outer /* nested */ */ package a:b@1.0.0;\n component c {  value: a, } // comment\n record a { z: u8, a: string, }\nenum b { one, two, }";
    assert_eq!(
        compile(first).unwrap().to_json().unwrap(),
        compile(second).unwrap().to_json().unwrap()
    );
}

#[test]
fn preserves_field_and_case_order() {
    let source = "package a:b@1.0.0; record r { z: u8, a: u8 }\nenum e { z, a } component c { z: u8, a: u8 }";
    let compiled = compile(source).unwrap();
    assert_eq!(compiled.schema().declarations[0].members[0].name, "z");
    let declaration = &compiled.schema().declarations[1];
    let MemberKind::Enum { cases } = &declaration.members[0].definition else {
        panic!("expected enum")
    };
    assert_eq!(cases, &["z", "a"]);
    let MemberKind::Record { fields } = &compiled.schema().declarations[2].members[0].definition
    else {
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
            "package a:b@1.0.0; use a:b@1.0.0{missing};",
            "unknown imported declaration",
        ),
        (
            "package a:b@1.0.0; use a:b@1.0.0{run}; interface a { run: func(); }",
            "unknown imported declaration",
        ),
        (
            "package a:b@1.0.0;\nuse a:b@1.0.0{x as u8};\n record x {} component b {  }",
            "reserved name",
        ),
        (
            "package a:b@1.0.0; use a:b@1.0.0{x as y, x as y}; record x {}",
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
            "package a:b@1.0.0; type x = y;\ntype y = x;",
            "recursive value type",
        ),
        (
            "package a:b@1.0.0; record x { child: list<x> }",
            "recursive value type",
        ),
        (
            "package a:b@1.0.0; type x = tuple<stream<u8>, x>;",
            "recursive value type",
        ),
        ("package a:b@1.0.0; enum x { a, a }", "duplicate field"),
        ("package a:b@1.0.0; enum x {}", "at least one case"),
        ("package a:b@1.0.0; variant x {}", "at least one case"),
        (
            "package a:b@1.0.0; interface a { f: func(x: u8, x: u8); }",
            "duplicate field",
        ),
        ("package a:b@1.0.0; record u8 {}", "reserved type"),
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
            "package a:b@1.0.0;\nuse other:package@1.0.0{x};\n interface a {  }",
            "unknown imported declaration",
        ),
        (
            "package a:b@1.0.0; system a { run: func(); }",
            "not allowed",
        ),
        (
            "package a:b@1.0.0; behaviour a { record x {} }",
            "not allowed",
        ),
        ("package a:b@1.0.0; use a:b@1.0.0{};", "at least one"),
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
        "component state { x: outer }",
        "interface events { changed: event<outer>; }",
    ] {
        let source = format!(
            "package a:b@1.0.0; type inner = stream<u8>;\nrecord outer {{ value: list<inner> }} {suffix}"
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
    let source = format!("package a:b@1.0.0; {aliases} type t2000 = u8;");
    compile(&source).unwrap();
}

#[test]
fn every_truncated_example_is_either_valid_or_a_diagnostic() {
    // Exercises all parser EOF paths, not just a single missing brace.
    for (offset, _) in SENSOR.char_indices() {
        let _ = compile(&SENSOR[..offset]);
    }
}
