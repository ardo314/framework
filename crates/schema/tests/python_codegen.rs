use framework_schema::{SchemaSource, compile_packages, generate_python};

#[test]
fn python_generation_is_deterministic_for_linked_versions_collisions_and_comments() {
    let first =
        "// private source comment\npackage foo-bar:baz@1.0.0; interface class { type none = u8; }";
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
