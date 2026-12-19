use framework_schema::{
    PythonPackageError, SchemaSource, compile_packages, generate_python, generate_python_package,
};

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
