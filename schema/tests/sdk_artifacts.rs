#[test]
fn sdk_generation_fixture_is_current() {
    let packages = framework_schema::compile_packages(&[framework_schema::SchemaSource {
        name: "fixture",
        text: include_str!("fixtures/sdk.framework"),
    }])
    .unwrap();
    assert_eq!(
        framework_schema::generate_rust_sdk(&packages),
        include_str!("../../sdks/rust/tests/fixtures/generated.rs")
    );
}

#[test]
fn standard_name_example_uses_current_generated_bindings() {
    let packages = framework_schema::compile_packages(&[framework_schema::SchemaSource {
        name: "names.framework",
        text: include_str!("../../schemas/standard/names.framework"),
    }])
    .unwrap();
    assert_eq!(
        framework_schema::generate_rust_sdk(&packages),
        include_str!("../../sdks/rust/examples/standard/names_bindings.rs")
    );
}

#[test]
fn sdk_reflection_fixture_matches_compiler_artifact() {
    let packages = framework_schema::compile_packages(&[framework_schema::SchemaSource {
        name: "values.framework",
        text: include_str!("../../sdks/rust/tests/fixtures/encoding/values.framework"),
    }])
    .unwrap();
    let expected: serde_json::Value = serde_json::from_str(&packages.to_json().unwrap()).unwrap();
    let actual: serde_json::Value =
        serde_json::from_str(include_str!("../../sdks/rust/tests/fixtures/values.json")).unwrap();
    assert_eq!(actual, expected);
}

const GEOMETRY_SOURCES: &[&str] = &[
    include_str!("../../schemas/standard/units.framework"),
    include_str!("../../schemas/standard/geometry.framework"),
    include_str!("../../examples/schemas/spatial-reading.framework"),
];

#[test]
fn standard_geometry_example_uses_exact_linked_generated_bindings() {
    let sources: Vec<_> = GEOMETRY_SOURCES
        .iter()
        .map(|text| framework_schema::SchemaSource {
            name: "standard-geometry",
            text,
        })
        .collect();
    let packages = framework_schema::compile_packages(&sources).unwrap();
    assert_eq!(
        framework_schema::generate_rust_sdk(&packages),
        include_str!("../../sdks/rust/examples/standard/geometry_bindings.rs")
    );
    assert!(framework_schema::compile_packages(&sources[1..]).is_err());
    let wrong_version = GEOMETRY_SOURCES[0].replace("units@1.0.0", "units@2.0.0");
    let mut stale = sources;
    stale[0].text = &wrong_version;
    assert!(framework_schema::compile_packages(&stale).is_err());
}
