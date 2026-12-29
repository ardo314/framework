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
    let packages = example("names");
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

fn example(name: &str) -> framework_schema::CompiledPackages {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../examples/schemas")
        .join(name);
    framework_schema::read_directory(&root, &[], 16 * 1024 * 1024)
        .unwrap()
        .packages
}

#[test]
fn camera_example_has_current_python_bindings_and_exact_dependency() {
    let packages = example("zivid");
    use std::path::Path;
    for (identity, expected) in [
        (
            "examples:camera@1.0.0",
            include_str!("../../examples/bindings/py/examples_camera/pyproject.toml"),
        ),
        (
            "examples:zivid@1.0.0",
            include_str!("../../examples/bindings/py/examples_zivid/pyproject.toml"),
        ),
    ] {
        let files = framework_schema::generate_python_distribution(&packages, identity).unwrap();
        assert_eq!(files[Path::new("pyproject.toml")], expected);
    }
    let camera =
        framework_schema::generate_python_package(&packages, "examples:camera@1.0.0").unwrap();
    assert_eq!(
        camera["_bindings.py"],
        include_str!("../../examples/bindings/py/examples_camera/src/examples_camera/_bindings.py")
    );
    assert_eq!(
        camera["__init__.py"],
        include_str!("../../examples/bindings/py/examples_camera/src/examples_camera/__init__.py")
    );
    let zivid = packages.package("examples:zivid@1.0.0").unwrap();
    assert_eq!(
        zivid.schema().dependencies[0].package,
        "examples:camera@1.0.0"
    );
    let generated =
        framework_schema::generate_python_package(&packages, "examples:zivid@1.0.0").unwrap();
    assert_eq!(
        generated["_bindings.py"],
        include_str!("../../examples/bindings/py/examples_zivid/src/examples_zivid/_bindings.py")
    );
    assert_eq!(
        generated["__init__.py"],
        include_str!("../../examples/bindings/py/examples_zivid/src/examples_zivid/__init__.py")
    );
    assert_eq!(
        generated["py.typed"],
        include_str!("../../examples/bindings/py/examples_zivid/src/examples_zivid/py.typed")
    );
}

#[test]
fn standard_geometry_example_uses_exact_linked_generated_bindings() {
    let packages = example("spatial");
    assert_eq!(
        framework_schema::generate_rust_sdk(&packages),
        include_str!("../../sdks/rust/examples/standard/geometry_bindings.rs")
    );
    assert_eq!(packages.packages().len(), 2);
}

#[test]
fn math_python_distribution_matches_compiler_artifacts() {
    let packages = example("math");
    assert_eq!(packages.packages().len(), 1);
    let files =
        framework_schema::generate_python_distribution(&packages, "examples:math@1.0.0").unwrap();
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../examples/bindings/py/examples_math");
    for (file, expected) in files {
        let path = directory.join(file);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            expected,
            "{}",
            path.display()
        );
    }
}

#[test]
fn rust_example_distributions_match_compiler_artifacts() {
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for (name, version) in [
        ("camera", "1.0.0"),
        ("zivid", "1.0.0"),
        ("math", "1.0.0"),
        ("spatial", "2.0.0"),
    ] {
        let packages = example(name);
        let identity = format!("examples:{name}@{version}");
        let files = framework_schema::generate_rust_distribution(&packages, &identity).unwrap();
        let directory = workspace
            .join("examples/bindings/rust")
            .join(format!("examples_{name}"));
        for (file, expected) in files {
            let path = directory.join(file);
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                expected,
                "{}",
                path.display()
            );
        }
    }
}

#[test]
fn typescript_example_distributions_match_compiler_artifacts() {
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for (name, version) in [
        ("camera", "1.0.0"),
        ("zivid", "1.0.0"),
        ("math", "1.0.0"),
        ("spatial", "2.0.0"),
    ] {
        let packages = example(name);
        let identity = format!("examples:{name}@{version}");
        let files =
            framework_schema::generate_typescript_distribution(&packages, &identity).unwrap();
        let directory = workspace
            .join("examples/bindings/ts")
            .join(format!("examples_{name}"));
        for (file, expected) in files {
            let path = directory.join(file);
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                expected,
                "{}",
                path.display()
            );
        }
    }
}
