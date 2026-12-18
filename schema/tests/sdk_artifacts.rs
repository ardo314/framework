#[test]
fn sdk_generation_fixture_is_current() {
    let packages = framework_schema::compile_packages(&[framework_schema::SchemaSource {
        name: "fixture",
        text: include_str!("fixtures/sdk.framework"),
    }])
    .unwrap();
    let generated =
        framework_schema::generate_rust_sdk_package(&packages, "test:sdk@1.0.0").unwrap();
    assert_eq!(
        generated["bindings.rs"],
        include_str!("../../sdks/rust/tests/fixtures/generated/bindings.rs")
    );
    assert_eq!(
        generated["lib.rs"],
        include_str!("../../sdks/rust/tests/fixtures/generated/lib.rs")
    );
}

#[test]
fn standard_name_example_uses_current_generated_bindings() {
    let packages = framework_schema::compile_packages(&[framework_schema::SchemaSource {
        name: "names.framework",
        text: include_str!("../../examples/schemas/names.framework"),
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
    include_str!("../../examples/schemas/units.framework"),
    include_str!("../../examples/schemas/geometry.framework"),
    include_str!("../../examples/schemas/spatial-reading.framework"),
];

#[test]
fn camera_example_has_current_python_bindings_and_exact_dependency() {
    let camera = framework_schema::SchemaSource {
        name: "camera.framework",
        text: include_str!("../../examples/schemas/camera.framework"),
    };
    let zivid = framework_schema::SchemaSource {
        name: "zivid.framework",
        text: include_str!("../../examples/schemas/zivid.framework"),
    };
    assert!(framework_schema::compile_packages(std::slice::from_ref(&zivid)).is_err());
    let packages = framework_schema::compile_packages(&[camera, zivid]).unwrap();
    let generated =
        framework_schema::generate_python_package(&packages, "examples:zivid@1.0.0").unwrap();
    assert_eq!(
        generated["_bindings.py"],
        include_str!("../../examples/zivid_bindings/src/examples_zivid/_bindings.py")
    );
    assert_eq!(
        generated["__init__.py"],
        include_str!("../../examples/zivid_bindings/src/examples_zivid/__init__.py")
    );
    assert_eq!(
        generated["py.typed"],
        include_str!("../../examples/zivid_bindings/src/examples_zivid/py.typed")
    );
}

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
