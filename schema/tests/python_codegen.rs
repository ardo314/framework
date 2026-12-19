use framework_schema::{
    PythonPackageError, SchemaSource, compile_packages, generate_python,
    generate_python_distribution, generate_python_package,
};
use std::path::Path;

#[test]
fn python_generation_is_deterministic_for_linked_versions_collisions_and_comments() {
    let first = "// private source comment\npackage foo-bar:baz@1.0.0; type none = u8;";
    let second = "package foo:bar-baz@1.0.0; component counter { from: u64 }";
    let third = "package foo:bar-baz@2.0.0; component counter { from: u32 }";
    let sources: Vec<_> = [first, second, third]
        .iter()
        .map(|text| SchemaSource {
            name: "names",
            text,
        })
        .collect();
    let packages = compile_packages(&sources).unwrap();
    let generated = generate_python(&packages);
    let reversed: Vec<_> = sources.into_iter().rev().collect();
    assert_eq!(
        generated,
        generate_python(&compile_packages(&reversed).unwrap())
    );
    assert!(!generated.contains('\r'));
    assert!(!generated.contains("private source comment"));
    assert!(generated.contains("class foo_bar_baz_v1_0_0:"));
    assert!(generated.contains("class foo_bar_baz_v1_0_0_2:"));
    assert!(generated.contains("class foo_bar_baz_v2_0_0:"));
    assert!(generated.contains("class None_(_fw.ValueBinding):"));
    assert!(generated.contains("from_: int"));
    for package in packages.packages() {
        assert!(generated.contains(package.fingerprint()));
    }
}

#[test]
fn independent_python_packages_reject_native_name_and_version_conflicts() {
    let first = "package foo-bar:baz@1.0.0; type count = u8;";
    let second = "package foo:bar-baz@1.0.0; type count = u8;";
    let third = "package foo-bar:baz@2.0.0; type count = u16;";
    for (dependency, import) in [(second, "foo:bar-baz@1.0.0"), (third, "foo-bar:baz@2.0.0")] {
        let root = format!(
            "package demo:root@1.0.0; use foo-bar:baz@1.0.0{{count as first}}; use {import}{{count as second}}; record both {{ a: first, b: second }}"
        );
        let sources = [first, dependency, &root].map(|text| SchemaSource {
            name: "names",
            text,
        });
        let packages = compile_packages(&sources).unwrap();
        assert!(matches!(
            generate_python_package(&packages, "demo:root@1.0.0"),
            Err(PythonPackageError::NameConflict { .. })
        ));
    }
}

#[test]
fn python_distribution_versions_are_lossless_for_supported_schema_versions() {
    for (schema_version, native_version) in [
        ("1.2.3", "1.2.3"),
        ("1.2.3-alpha.2", "1.2.3a2"),
        ("1.2.3-beta.0", "1.2.3b0"),
        ("1.2.3-rc.4+build.7", "1.2.3rc4+build.7"),
        ("1.2.3+local.1", "1.2.3+local.1"),
    ] {
        let identity = format!("demo:camera@{schema_version}");
        let source = format!("package {identity}; record frame {{ data: blob }}");
        let packages = compile_packages(&[SchemaSource {
            name: "camera",
            text: &source,
        }])
        .unwrap();
        let files = generate_python_distribution(&packages, &identity).unwrap();
        let manifest: toml::Value = toml::from_str(&files[Path::new("pyproject.toml")]).unwrap();
        assert_eq!(manifest["project"]["name"].as_str(), Some("demo-camera"));
        assert_eq!(
            manifest["project"]["version"].as_str(),
            Some(native_version)
        );
        assert!(files[Path::new("src/demo_camera/_bindings.py")].contains(&identity));
        assert!(files.contains_key(Path::new("src/demo_camera/py.typed")));
    }
    for schema_version in [
        "1.2.3-preview.2",
        "1.2.3-alpha.1.extra",
        "1.2.3+Build",
        "1.2.3+build-1",
        "1.2.3+01",
    ] {
        let identity = format!("demo:camera@{schema_version}");
        let source = format!("package {identity}; record frame {{ data: blob }}");
        let packages = compile_packages(&[SchemaSource {
            name: "camera",
            text: &source,
        }])
        .unwrap();
        assert!(
            matches!(generate_python_distribution(&packages, &identity), Err(PythonPackageError::UnsupportedVersion(package)) if package == identity)
        );
        assert!(generate_python_package(&packages, &identity).is_ok());
    }
}
