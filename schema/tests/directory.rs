mod common;

use common::TempDirectory;
use framework_schema::{
    SchemaSource, compile_directory, compile_packages, generate_python_distribution,
    generate_rust_distribution, generate_typescript_distribution,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn package(
    workspace: &Path,
    directory: &str,
    name: &str,
    version: &str,
    dependencies: &str,
    source: &str,
) -> PathBuf {
    let path = workspace.join(directory);
    fs::create_dir_all(path.join("src")).unwrap();
    fs::write(path.join("schema.toml"), format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n[dependencies]\n{dependencies}\n")).unwrap();
    fs::write(path.join("src/main.framework"), source).unwrap();
    path
}

#[test]
fn multi_file_packages_preserve_exact_identity_and_reconstruction() {
    let workspace = TempDirectory::new();
    package(
        &workspace.0,
        "camera",
        "examples:camera",
        "1.0.0",
        "",
        "record frame { data: blob } interface camera { capture: func() -> frame; }",
    );
    let root = package(
        &workspace.0,
        "zivid",
        "examples:zivid",
        "1.0.0",
        "\"examples:camera\" = \"^1.0.0\"",
        "use camera.{frame as sample}; record result-frame { frame: sample }",
    );
    fs::create_dir(root.join("src/nested")).unwrap();
    fs::write(root.join("src/nested/contract.framework"), "use camera.{camera, frame as image}; behaviour zivid implements camera { latest: func() -> result-frame; other: func() -> image; }").unwrap();
    let first = compile_directory(&root, &[], false).unwrap();
    let compiled = first.packages.package("examples:zivid@1.0.0").unwrap();
    assert_eq!(compiled.schema().declarations.len(), 2);
    let exact = first
        .packages
        .packages()
        .iter()
        .map(|p| SchemaSource {
            name: p.schema().package.as_str(),
            text: p.source(),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        first.packages.to_json().unwrap(),
        compile_packages(&exact).unwrap().to_json().unwrap()
    );
    let exact = first
        .packages
        .packages()
        .iter()
        .map(|p| SchemaSource {
            name: p.schema().package.as_str(),
            text: p.reflection_source(),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        first.packages.to_json().unwrap(),
        compile_packages(&exact).unwrap().to_json().unwrap()
    );
    fs::rename(
        root.join("src/main.framework"),
        root.join("src/nested/renamed.framework"),
    )
    .unwrap();
    assert_eq!(
        first.packages.to_json().unwrap(),
        compile_directory(&root, &[], false)
            .unwrap()
            .packages
            .to_json()
            .unwrap()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_framework-schema"))
        .arg("generate-python")
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("examples:zivid@1.0.0"));
}

#[test]
fn version_ranges_lock_and_update_the_exact_dependency() {
    let workspace = TempDirectory::new();
    package(
        &workspace.0,
        "camera-old",
        "camera",
        "1.2.0",
        "",
        "record frame { data: blob }",
    );
    let root = package(
        &workspace.0,
        "app",
        "app",
        "1.0.0",
        "camera = \"^1.2.0\"",
        "use camera.{frame}; record video { image: frame }",
    );
    let first = compile_directory(&root, &[], false).unwrap();
    assert!(first.packages.package("schema:camera@1.2.0").is_some());
    let newer = package(
        &workspace.0,
        "camera-new",
        "camera",
        "1.4.0",
        "",
        "record frame { data: blob }",
    );
    package(
        &workspace.0,
        "camera-major",
        "camera",
        "2.0.0",
        "",
        "record frame { data: blob }",
    );
    let locked = compile_directory(&root, &[], false).unwrap();
    assert_eq!(
        first.packages.to_json().unwrap(),
        locked.packages.to_json().unwrap()
    );
    let locked_distribution = generate_python_distribution(&locked.packages, &locked.root).unwrap();
    assert!(locked_distribution[Path::new("pyproject.toml")].contains("schema-camera==1.2.0"));
    let locked_rust = generate_rust_distribution(&locked.packages, &locked.root).unwrap();
    assert!(locked_rust[Path::new("Cargo.toml")].contains("schema-camera = \"=1.2.0\""));
    let locked_ts = generate_typescript_distribution(&locked.packages, &locked.root).unwrap();
    assert!(locked_ts[Path::new("package.json")].contains("\"@schema/camera\": \"1.2.0\""));
    let updated = compile_directory(&root, &[], true).unwrap();
    assert!(updated.packages.package("schema:camera@1.4.0").is_some());
    let updated_distribution =
        generate_python_distribution(&updated.packages, &updated.root).unwrap();
    assert!(updated_distribution[Path::new("pyproject.toml")].contains("schema-camera==1.4.0"));
    let updated_rust = generate_rust_distribution(&updated.packages, &updated.root).unwrap();
    assert!(updated_rust[Path::new("Cargo.toml")].contains("schema-camera = \"=1.4.0\""));
    let updated_ts = generate_typescript_distribution(&updated.packages, &updated.root).unwrap();
    assert!(updated_ts[Path::new("package.json")].contains("\"@schema/camera\": \"1.4.0\""));
    fs::write(
        newer.join("src/main.framework"),
        "record frame { data: string }",
    )
    .unwrap();
    assert!(
        compile_directory(&root, &[], false)
            .err()
            .unwrap()
            .to_string()
            .contains("fingerprint changed")
    );
    assert!(compile_directory(&root, &[], true).is_ok());
}

#[test]
fn import_scopes_and_manifest_dependencies_are_enforced() {
    let workspace = TempDirectory::new();
    package(
        &workspace.0,
        "camera",
        "camera",
        "1.0.0",
        "",
        "record frame { data: blob }",
    );
    let root = package(
        &workspace.0,
        "app",
        "app",
        "1.0.0",
        "camera = \"1.0.0\"",
        "use camera.{frame}; record first { image: frame }",
    );
    let second = root.join("src/second.framework");
    fs::write(&second, "record second { image: frame }").unwrap();
    assert!(
        compile_directory(&root, &[], false)
            .err()
            .unwrap()
            .to_string()
            .contains("unknown value type")
    );
    fs::write(
        &second,
        "use camera.{frame}; record second { image: frame }",
    )
    .unwrap();
    assert!(compile_directory(&root, &[], false).is_ok());
    fs::write(&second, "record first {} ").unwrap();
    assert!(
        compile_directory(&root, &[], false)
            .err()
            .unwrap()
            .to_string()
            .contains("duplicate declaration")
    );
    fs::write(&second, "use missing.{frame}; record second {} ").unwrap();
    assert!(
        compile_directory(&root, &[], false)
            .err()
            .unwrap()
            .to_string()
            .contains("undeclared dependency")
    );
    fs::write(&second, "record second {} ").unwrap();
    fs::write(root.join("src/main.framework"), "record first {}").unwrap();
    let compiled = compile_directory(&root, &[], false).unwrap();
    assert_eq!(
        compiled
            .packages
            .package("schema:app@1.0.0")
            .unwrap()
            .schema()
            .dependencies
            .len(),
        1
    );
    let distribution = generate_python_distribution(&compiled.packages, &compiled.root).unwrap();
    assert!(distribution[Path::new("pyproject.toml")].contains("schema-camera==1.0.0"));
    let rust = generate_rust_distribution(&compiled.packages, &compiled.root).unwrap();
    assert!(rust[Path::new("Cargo.toml")].contains("schema-camera = \"=1.0.0\""));
    let ts = generate_typescript_distribution(&compiled.packages, &compiled.root).unwrap();
    assert!(ts[Path::new("package.json")].contains("\"@schema/camera\": \"1.0.0\""));
}

#[test]
fn dependency_lock_pins_transitive_versions_for_independent_builds() {
    let workspace = TempDirectory::new();
    package(
        &workspace.0,
        "types-old",
        "types",
        "1.0.0",
        "",
        "record item {}",
    );
    let api = package(
        &workspace.0,
        "api",
        "api",
        "1.0.0",
        "types = \"^1.0.0\"",
        "use types.{item}; interface api { get: func() -> item; }",
    );
    let api_build = compile_directory(&api, &[], false).unwrap();
    package(
        &workspace.0,
        "types-new",
        "types",
        "1.1.0",
        "",
        "record item {}",
    );
    let app = package(
        &workspace.0,
        "app",
        "app",
        "1.0.0",
        "api = \"1.0.0\"",
        "use api.{api}; behaviour app implements api;",
    );
    let app_build = compile_directory(&app, &[], false).unwrap();
    assert_eq!(
        api_build
            .packages
            .package("schema:api@1.0.0")
            .unwrap()
            .fingerprint(),
        app_build
            .packages
            .package("schema:api@1.0.0")
            .unwrap()
            .fingerprint()
    );
    assert!(app_build.packages.package("schema:types@1.1.0").is_none());
    compile_directory(&api, &[], true).unwrap();
    assert!(
        compile_directory(&app, &[], false)
            .err()
            .unwrap()
            .to_string()
            .contains("conflicting lockfiles")
    );
    let updated = compile_directory(&app, &[], true).unwrap();
    assert!(updated.packages.package("schema:types@1.1.0").is_some());
}
