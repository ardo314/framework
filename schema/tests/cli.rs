mod common;

use common::TempDirectory;
use std::{fs, path::PathBuf, process::Command};

fn command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_framework-schema"))
}

#[test]
fn cli_checks_and_compiles_the_example_to_stdout_or_file() {
    let input = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../examples/schemas/sensors");
    let checked = command().arg("check").arg(&input).output().unwrap();
    assert!(checked.status.success());
    assert!(checked.stdout.is_empty());
    let stdout = command().arg("compile").arg(&input).output().unwrap();
    assert!(stdout.status.success());
    let artifact: serde_json::Value = serde_json::from_slice(&stdout.stdout).unwrap();
    assert_eq!(
        artifact["packages"][0]["schema"]["package"],
        "examples:sensors@1.0.0"
    );
    let temp = TempDirectory::new();
    let output = temp.0.join("artifact.json");
    assert!(
        command()
            .arg("compile")
            .arg(&input)
            .arg("--output")
            .arg(&output)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(fs::read(output).unwrap(), stdout.stdout);
}

#[test]
fn invalid_input_fails_without_overwriting_existing_output() {
    let temp = TempDirectory::new();
    let input = temp.0.join("invalid.framework");
    let output = temp.0.join("artifact.json");
    fs::write(&input, "package a:b@1.0.0; component x { a: missing }").unwrap();
    fs::write(&output, "keep this").unwrap();
    let result = command()
        .arg("compile")
        .arg(&input)
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(!result.status.success());
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(stderr.contains("invalid.framework:1:"));
    assert!(stderr.contains("unknown value type"));
    assert_eq!(fs::read_to_string(output).unwrap(), "keep this");
}

#[test]
fn cli_rejects_bad_arguments_missing_files_and_source_overwrite() {
    for args in [
        vec![],
        vec!["invalid"],
        vec!["check"],
        vec!["check", "missing.framework"],
        vec!["compile", "missing.framework", "--output"],
        vec!["check", "file", "--output", "other"],
        vec!["link"],
        vec!["link", "--output", "file"],
        vec!["link", "missing.framework", "--output"],
        vec!["link", "missing.framework", "--unknown"],
    ] {
        assert!(!command().args(args).output().unwrap().status.success());
    }
    assert!(command().arg("--help").output().unwrap().status.success());
    let temp = TempDirectory::new();
    let input = temp.0.join("source.framework");
    let source = "package a:b@1.0.0; component x;";
    fs::write(&input, source).unwrap();
    let result = command()
        .arg("compile")
        .arg(&input)
        .arg("--output")
        .arg(&input)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_eq!(fs::read_to_string(input).unwrap(), source);
}

#[test]
fn cli_links_sources_in_any_order_to_stdout_or_file() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linked");
    let inputs = [
        root.join("device.framework"),
        root.join("types.framework"),
        root.join("api.framework"),
    ];
    let result = command().arg("link").args(&inputs).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bundle: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(bundle["format"], "framework-schema-bundle-v0.1");
    assert_eq!(bundle["packages"].as_array().unwrap().len(), 3);
    let temp = TempDirectory::new();
    let output = temp.0.join("bundle.json");
    let written = command()
        .arg("link")
        .args(inputs.iter().rev())
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(written.status.success());
    assert!(written.stdout.is_empty());
    assert_eq!(fs::read(output).unwrap(), result.stdout);
}

#[test]
fn cli_generates_typescript_and_keeps_inputs_and_existing_output_on_failure() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linked");
    let inputs = [
        root.join("device.framework"),
        root.join("types.framework"),
        root.join("api.framework"),
    ];
    let stdout = command()
        .arg("generate-typescript")
        .args(&inputs)
        .output()
        .unwrap();
    assert!(
        stdout.status.success(),
        "{}",
        String::from_utf8_lossy(&stdout.stderr)
    );
    let source = String::from_utf8(stdout.stdout.clone()).unwrap();
    assert!(source.contains("export namespace demo_types_v1_0_0"));
    assert!(source.contains("class Reading extends _fw.ValueBinding"));
    assert!(source.contains("class Value extends _fw.ComponentBinding"));
    assert!(source.contains("export interface Implementation"));
    assert!(source.contains("class Client extends _fw.GeneratedCallable"));
    let event_output = command()
        .arg("generate-typescript")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sdk.framework"))
        .output()
        .unwrap();
    assert!(event_output.status.success());
    let events = String::from_utf8(event_output.stdout).unwrap();
    assert!(events.contains("export namespace Events"));
    assert!(events.contains("export const Changed = new _fw.EventBinding<bigint>"));
    assert!(!source.contains('\r'));
    let temp = TempDirectory::new();
    let output = temp.0.join("bindings.ts");
    let generated = command()
        .arg("generate-typescript")
        .args(inputs.iter().rev())
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(generated.status.success());
    assert!(generated.stdout.is_empty());
    assert_eq!(fs::read(&output).unwrap(), stdout.stdout);
    let missing = command()
        .arg("generate-typescript")
        .arg(&inputs[0])
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert_eq!(fs::read(&output).unwrap(), stdout.stdout);
    let before = fs::read(&inputs[0]).unwrap();
    let overwrite = command()
        .arg("generate-typescript")
        .args(&inputs)
        .arg("--output")
        .arg(&inputs[0])
        .output()
        .unwrap();
    assert!(!overwrite.status.success());
    assert_eq!(fs::read(&inputs[0]).unwrap(), before);
    for args in [
        vec!["generate-typescript"],
        vec!["generate-typescript", "--output", "file"],
        vec!["generate-typescript", "missing", "--unknown"],
    ] {
        assert!(!command().args(args).output().unwrap().status.success());
    }
    let invalid = temp.0.join("invalid.framework");
    fs::write(
        &invalid,
        "package a:b@1.0.0; component bad { value: missing }",
    )
    .unwrap();
    assert!(
        !command()
            .arg("generate-typescript")
            .arg(&invalid)
            .arg("--output")
            .arg(&output)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read(output).unwrap(), stdout.stdout);
}

#[test]
fn cli_generates_python_to_stdout_or_file_and_preserves_output_on_failure() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linked");
    let inputs = [
        root.join("device.framework"),
        root.join("types.framework"),
        root.join("api.framework"),
    ];
    let stdout = command()
        .arg("generate-python")
        .args(&inputs)
        .output()
        .unwrap();
    assert!(
        stdout.status.success(),
        "{}",
        String::from_utf8_lossy(&stdout.stderr)
    );
    let source = String::from_utf8(stdout.stdout.clone()).unwrap();
    assert!(source.contains("class demo_types_v1_0_0:"));
    assert!(source.contains("class Reading(_fw.ValueBinding):"));
    assert!(source.contains("class Client(_fw.GeneratedCallable):"));
    assert!(source.contains("async def read("));
    assert!(source.contains("async def register("));
    let events = command()
        .arg("generate-python")
        .arg(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/python/world.framework"),
        )
        .arg(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/python/streams.framework"),
        )
        .output()
        .unwrap();
    assert!(events.status.success());
    let events = String::from_utf8(events.stdout).unwrap();
    assert!(events.contains("class Changed(_fw.EventBinding["));
    assert!(events.contains("CONTRACT = \"test:python-world@1.0.0/events\""));
    assert!(events.contains("NAME = \"changed\""));
    assert!(events.contains("_fw.StreamId["));
    let temp = TempDirectory::new();
    let output = temp.0.join("bindings.py");
    let result = command()
        .arg("generate-python")
        .args(inputs.iter().rev())
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(result.stdout.is_empty());
    assert_eq!(fs::read(&output).unwrap(), stdout.stdout);
    // Missing exact dependencies must fail before replacing an existing artifact.
    let failed = command()
        .arg("generate-python")
        .arg(&inputs[0])
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert_eq!(fs::read(&output).unwrap(), stdout.stdout);
    let source_before = fs::read(&inputs[0]).unwrap();
    let overwrite = command()
        .arg("generate-python")
        .args(&inputs)
        .arg("--output")
        .arg(&inputs[0])
        .output()
        .unwrap();
    assert!(!overwrite.status.success());
    assert_eq!(fs::read(&inputs[0]).unwrap(), source_before);
    for args in [
        vec!["generate-python"],
        vec!["generate-python", "--output", "file"],
        vec!["generate-python", "missing", "--unknown"],
    ] {
        assert!(!command().args(args).output().unwrap().status.success());
    }
}

#[test]
fn linking_errors_keep_output_intact_and_cannot_overwrite_any_input() {
    let temp = TempDirectory::new();
    let base = temp.0.join("types.framework");
    let consumer = temp.0.join("api.framework");
    let output = temp.0.join("bundle.json");
    fs::write(&base, "package demo:types@1.0.0; type reading = u32;").unwrap();
    fs::write(
        &consumer,
        "package demo:api@1.0.0;\nuse demo:types@2.0.0{reading};\n interface api {  }",
    )
    .unwrap();
    fs::write(&output, "preserve existing artifact").unwrap();
    let failed = command()
        .arg("link")
        .arg(&base)
        .arg(&consumer)
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let error = String::from_utf8(failed.stderr).unwrap();
    assert!(error.contains("api.framework:2:"));
    assert!(error.contains("missing exact dependency"));
    assert_eq!(
        fs::read_to_string(&output).unwrap(),
        "preserve existing artifact"
    );
    fs::write(
        &consumer,
        "package demo:api@1.0.0;\nuse demo:types@1.0.0{reading};\n interface api {  }",
    )
    .unwrap();
    for path in [&base, &consumer] {
        let original = fs::read(path).unwrap();
        let result = command()
            .arg("link")
            .arg(&base)
            .arg(&consumer)
            .arg("--output")
            .arg(path)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert_eq!(fs::read(path).unwrap(), original);
    }
}

#[test]
fn cli_generates_native_sdk_adapters_without_overwriting_sources() {
    let input = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sdk.framework");
    let output = command()
        .arg("generate-rust-sdk")
        .arg(&input)
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("framework_sdk::TypedCall"));
    assert!(text.contains("pub const SCHEMA_ROWS: &[::framework_sdk::SchemaRow<'static>]"));
    assert!(text.contains("canonical:"));
    assert!(text.contains("pub const SCHEMA_SOURCES: &[::framework_sdk::SchemaSource<'static>]"));
    assert!(text.contains("source:"));
    assert!(text.contains("+ ::core::marker::Send"));
    assert!(text.contains("framework_sdk::TupleUnit"));
    assert!(text.lines().all(|line| line == line.trim_end()));
    let before = fs::read(&input).unwrap();
    assert!(
        !command()
            .arg("generate-rust-sdk")
            .arg(&input)
            .arg("--output")
            .arg(&input)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read(input).unwrap(), before);
}

#[test]
fn cli_generates_stream_clients_and_linked_nominal_contracts() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/typescript");
    let result = command()
        .arg("generate-typescript")
        .arg(root.join("streams.framework"))
        .arg(root.join("stream-values.framework"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(text.contains("echo(arg0: test_typescript_stream_values_v1_0_0.packet.Packet, options: _fw.InvokeOptions = {}): _fw.GeneratedStreamCall<test_typescript_stream_values_v1_0_0.packet.Packet>"));
    assert!(text.contains("context: _fw.StreamingServiceContext"));
    assert!(text.contains("_fw.Stream<test_typescript_stream_values_v1_0_0.reading.Reading>"));
    assert!(text.contains("async progress(options: _fw.InvokeOptions = {}): Promise<bigint>"));
    assert!(!text.contains(": never"));
}

#[test]
fn scaffold_commands_generate_inherited_handlers_without_overwriting_implementations() {
    let temp = TempDirectory::new();
    let root = temp.0.join("root.framework");
    let dep = temp.0.join("dependency.framework");
    fs::write(
        &dep,
        "package a:dep@1.0.0; interface camera { capture: func() -> list<u8>; } service unrelated;",
    )
    .unwrap();
    fs::write(&root, "package a:root@1.0.0; use a:dep@1.0.0{camera}; behaviour device implements camera; service worker { read: func() -> u64; } system scheduler;").unwrap();
    for (generator, expected, import, linked_import, startup) in [
        (
            "scaffold-python",
            "async def capture",
            "from a_root import linked as _schema",
            "import bindings as _schema",
            [
                "ensure_schema",
                "get_or_create_entity",
                "attach_behaviour",
                "attach_service",
                "attach_system",
                "client.run",
            ],
        ),
        (
            "scaffold-typescript",
            "async capture",
            "import { linked as bindings } from \"@a/root\"",
            "from \"./bindings.js\"",
            [
                "ensureSchema",
                "getOrCreateEntity",
                "attachBehaviour",
                "attachService",
                "attachSystem",
                "client.run",
            ],
        ),
        (
            "scaffold-rust",
            "async fn capture",
            "use a_root::linked as bindings",
            "include!(\"bindings.rs\")",
            [
                "ensure_schema",
                "get_or_create_entity",
                "attach_behaviour",
                "attach_service",
                "attach_system",
                "client.run",
            ],
        ),
    ] {
        let path = temp.0.join(generator);
        let result = command()
            .args([generator])
            .arg(&root)
            .arg(&dep)
            .arg("--output")
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains(expected), "{content}");
        assert!(content.contains(import), "{content}");
        assert!(!content.contains("unrelated"), "{content}");
        assert!(content.contains("worker"), "{content}");
        for operation in startup {
            assert!(content.contains(operation), "{content}");
        }
        assert!(
            !command()
                .args([generator])
                .arg(&root)
                .arg(&dep)
                .arg("--output")
                .arg(&path)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
        let legacy = command()
            .args([generator, "--linked"])
            .arg(&root)
            .arg(&dep)
            .output()
            .unwrap();
        assert!(legacy.status.success());
        assert!(
            String::from_utf8(legacy.stdout)
                .unwrap()
                .contains(linked_import)
        );
    }
}

#[test]
fn recursive_generation_emits_diamond_once_and_preflights_the_whole_tree() {
    let temp = TempDirectory::new();
    let root = temp.0.join("root.framework");
    let left = temp.0.join("left.framework");
    let right = temp.0.join("right.framework");
    let leaf = temp.0.join("leaf.framework");
    let unused = temp.0.join("unused.framework");
    fs::write(&leaf, "package a:leaf@1.2.3; type bytes = list<u8>;").unwrap();
    fs::write(
        &left,
        "package a:left@1.0.0; dependency a:leaf@1.2.3; service left;",
    )
    .unwrap();
    fs::write(
        &right,
        "package a:right@1.0.0; dependency a:leaf@1.2.3; service right;",
    )
    .unwrap();
    fs::write(
        &root,
        "package a:root@1.0.0; dependency a:left@1.0.0; dependency a:right@1.0.0; service root;",
    )
    .unwrap();
    fs::write(&unused, "package a:unused@1.0.0; service unused;").unwrap();
    let output = temp.0.join("bindings");
    let generate = |dependencies: &[&PathBuf]| {
        command()
            .arg("generate-packages")
            .arg(&root)
            .args(dependencies)
            .arg("--recursive-dir")
            .arg(&output)
            .output()
            .unwrap()
    };
    let result = generate(&[&left, &right, &leaf, &unused]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for (language, manifest) in [
        ("py", "pyproject.toml"),
        ("rust", "Cargo.toml"),
        ("ts", "package.json"),
    ] {
        let directory = output.join(language);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 4);
        for name in ["root", "leaf", "left", "right"] {
            assert!(directory.join(format!("a_{name}")).join(manifest).is_file());
        }
        let root_manifest = fs::read_to_string(directory.join("a_root").join(manifest)).unwrap();
        assert!(!root_manifest.contains("1.2.3"));
        assert!(
            fs::read_to_string(directory.join("a_left").join(manifest))
                .unwrap()
                .contains("1.2.3")
        );
    }
    let manifest = output.join("py/a_root/pyproject.toml");
    let original = fs::read(&manifest).unwrap();
    assert!(generate(&[&unused, &leaf, &right, &left]).status.success());
    assert_eq!(fs::read(&manifest).unwrap(), original);
    let owned = output.join("ts/a_root/package.json");
    fs::write(&owned, "{}").unwrap();
    fs::write(
        &root,
        "package a:root@1.0.1; dependency a:left@1.0.0; dependency a:right@1.0.0; service root;",
    )
    .unwrap();
    assert!(!generate(&[&left, &right, &leaf, &unused]).status.success());
    assert_eq!(fs::read(&manifest).unwrap(), original);
    assert_eq!(fs::read_to_string(&owned).unwrap(), "{}");
}

#[test]
fn recursive_generation_uses_locked_directories_and_supports_per_language_output() {
    let temp = TempDirectory::new();
    let input = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../examples/schemas/spatial");
    let output = temp.0.join("bindings");
    let result = command()
        .arg("generate-typescript")
        .arg(&input)
        .arg("--recursive-dir")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read_dir(&output).unwrap().count(), 1);
    for name in ["units", "geometry", "spatial"] {
        let path = format!("ts/examples_{name}/package.json");
        assert_eq!(
            fs::read(output.join(&path)).unwrap(),
            fs::read(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../examples/bindings")
                    .join(path)
            )
            .unwrap()
        );
    }
}

#[test]
fn recursive_generation_keeps_supported_simultaneous_versions_in_distinct_directories() {
    let temp = TempDirectory::new();
    let root = temp.0.join("root.framework");
    let first = temp.0.join("first.framework");
    let second = temp.0.join("second.framework");
    fs::write(&first, "package a:leaf@1.0.0; service leaf;").unwrap();
    fs::write(&second, "package a:leaf@2.0.0; service leaf;").unwrap();
    fs::write(
        &root,
        "package a:root@1.0.0; dependency a:leaf@1.0.0; dependency a:leaf@2.0.0; service root;",
    )
    .unwrap();
    let output = temp.0.join("bindings");
    let generate = |generator: &str| {
        command()
            .arg(generator)
            .args([&root, &first, &second])
            .arg("--recursive-dir")
            .arg(&output)
            .output()
            .unwrap()
    };
    let rejected = generate("generate-packages");
    assert!(!rejected.status.success());
    assert!(!output.exists());
    for (generator, folder, manifest) in [
        ("generate-rust-sdk", "rust", "Cargo.toml"),
        ("generate-typescript", "ts", "package.json"),
    ] {
        let result = generate(generator);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        for version in ["1.0.0", "2.0.0"] {
            let path = output
                .join(folder)
                .join(format!("a_leaf@{version}"))
                .join(manifest);
            assert!(fs::read_to_string(path).unwrap().contains(version));
        }
    }
}

#[test]
fn recursive_typescript_generation_distinguishes_colliding_flattened_names() {
    let temp = TempDirectory::new();
    let root = temp.0.join("root.framework");
    let first = temp.0.join("first.framework");
    let second = temp.0.join("second.framework");
    fs::write(&first, "package a-b:c@1.0.0; service first;").unwrap();
    fs::write(&second, "package a:b-c@1.0.0; service second;").unwrap();
    fs::write(
        &root,
        "package a:root@1.0.0; dependency a-b:c@1.0.0; dependency a:b-c@1.0.0; service root;",
    )
    .unwrap();
    let output = temp.0.join("bindings");
    let result = command()
        .arg("generate-typescript")
        .args([&root, &first, &second])
        .arg("--recursive-dir")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for (folder, name) in [("a-b@c", "@a-b/c"), ("a@b-c", "@a/b-c")] {
        let manifest: serde_json::Value = serde_json::from_slice(
            &fs::read(output.join("ts").join(folder).join("package.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["name"], name);
    }
}

#[test]
fn package_output_selects_root_and_exact_dependency_closure() {
    let temp = TempDirectory::new();
    let root = temp.0.join("root.framework");
    let dep = temp.0.join("dep.framework");
    let leaf = temp.0.join("leaf.framework");
    let unrelated = temp.0.join("other.framework");
    fs::write(&leaf, "package a:leaf@1.0.0; type bytes = list<u8>;").unwrap();
    fs::write(&dep, "package a:dep@1.0.0; use a:leaf@1.0.0{bytes}; interface camera { capture: func() -> bytes; }").unwrap();
    fs::write(&root, "package a:root@1.0.0; use a:dep@1.0.0{camera}; behaviour device implements camera; service linked;").unwrap();
    fs::write(&unrelated, "package a:unrelated@1.0.0; service unrelated;").unwrap();
    for (generator, entry, implementation) in [
        ("generate-python", "__init__.py", "_bindings.py"),
        ("generate-typescript", "index.ts", "bindings.ts"),
        ("generate-rust-sdk", "lib.rs", "bindings.rs"),
    ] {
        let directory = temp.0.join(generator);
        let generate = || {
            command()
                .arg(generator)
                .arg(&root)
                .arg(&unrelated)
                .arg(&dep)
                .arg(&leaf)
                .arg("--package-dir")
                .arg(&directory)
                .output()
                .unwrap()
        };
        let result = generate();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let facade = fs::read_to_string(directory.join(entry)).unwrap();
        let content = fs::read_to_string(directory.join(implementation)).unwrap();
        assert!(facade.contains("device"));
        assert!(facade.contains("linked_2"));
        assert!(content.contains("a:root@1.0.0/device"));
        if generator == "generate-python" {
            assert!(content.contains("from a_dep._bindings import"));
            assert!(!content.contains("from a_leaf._bindings import"));
            assert!(!content.contains("class a_dep_v1_0_0:"));
            assert!(!content.contains("class a_leaf_v1_0_0:"));
            assert!(content.contains("a_leaf_v1_0_0.bytes.Bytes"));
        } else if generator == "generate-rust-sdk" {
            assert!(content.contains("pub use ::a_dep::linked::a_dep_v1_0_0"));
            assert!(content.contains("pub use ::a_dep::linked::a_leaf_v1_0_0"));
            assert!(!content.contains("pub use ::a_leaf::linked"));
            assert!(!content.contains("pub mod a_dep_v1_0_0 {"));
            assert!(!content.contains("pub mod a_leaf_v1_0_0 {"));
            assert!(content.contains("a_leaf_v1_0_0::bytes::Bytes"));
        } else {
            assert!(content.contains("from \"@a/dep\""));
            assert!(!content.contains("from \"@a/leaf\""));
            assert!(!content.contains("export namespace a_dep_v1_0_0 {"));
            assert!(!content.contains("export namespace a_leaf_v1_0_0 {"));
            assert!(content.contains("a_leaf_v1_0_0.bytes.Bytes"));
        }
        assert!(content.contains("capture"));
        assert!(!content.contains("a:unrelated@1.0.0"));
        assert!(generate().status.success());
        assert_eq!(fs::read_to_string(directory.join(entry)).unwrap(), facade);
        assert_eq!(
            fs::read_to_string(directory.join(implementation)).unwrap(),
            content
        );
        fs::write(directory.join(entry), "developer-owned code").unwrap();
        assert!(!generate().status.success());
        assert_eq!(
            fs::read_to_string(directory.join(entry)).unwrap(),
            "developer-owned code"
        );
        assert_eq!(
            fs::read_to_string(directory.join(implementation)).unwrap(),
            content
        );
    }
}

#[test]
fn typescript_distribution_cli_emits_and_protects_native_manifests() {
    let temp = TempDirectory::new();
    let root = temp.0.join("root.framework");
    let dep = temp.0.join("dep.framework");
    fs::write(
        &dep,
        "package demo:camera@1.0.0; interface camera { capture: func() -> list<u8>; }",
    )
    .unwrap();
    fs::write(&root, "package demo:zivid@2.0.0; use demo:camera@1.0.0{camera}; behaviour device implements camera;").unwrap();
    let distribution = temp.0.join("typescript-distribution");
    let generate = || {
        command()
            .arg("generate-typescript")
            .arg(&root)
            .arg(&dep)
            .arg("--distribution-dir")
            .arg(&distribution)
            .output()
            .unwrap()
    };
    let output = generate();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest = fs::read_to_string(distribution.join("package.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    assert_eq!(parsed["name"], "@demo/zivid");
    assert_eq!(parsed["dependencies"]["@demo/camera"], "1.0.0");
    assert_eq!(parsed["dependencies"]["@framework/world-sdk"], "0.1.0");
    assert!(distribution.join("tsconfig.json").is_file());
    assert!(distribution.join("src/index.ts").is_file());
    assert!(distribution.join("src/bindings.ts").is_file());
    assert!(generate().status.success());
    assert_eq!(
        fs::read_to_string(distribution.join("package.json")).unwrap(),
        manifest
    );
    fs::write(
        distribution.join("package.json"),
        "{\"name\":\"hand-written\"}",
    )
    .unwrap();
    assert!(!generate().status.success());
    assert_eq!(
        fs::read_to_string(distribution.join("package.json")).unwrap(),
        "{\"name\":\"hand-written\"}"
    );
}

#[test]
fn rust_distribution_cli_emits_exact_manifest_and_protects_manual_metadata() {
    let temp = TempDirectory::new();
    let root = temp.0.join("root.framework");
    let dep = temp.0.join("dep.framework");
    fs::write(
        &dep,
        "package demo:camera@1.0.0; interface camera { capture: func() -> list<u8>; }",
    )
    .unwrap();
    fs::write(&root, "package demo:zivid@2.0.0; use demo:camera@1.0.0{camera}; behaviour device implements camera;").unwrap();
    let distribution = temp.0.join("rust-distribution");
    let generate = || {
        command()
            .arg("generate-rust-sdk")
            .arg(&root)
            .arg(&dep)
            .arg("--distribution-dir")
            .arg(&distribution)
            .output()
            .unwrap()
    };
    let output = generate();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest = fs::read_to_string(distribution.join("Cargo.toml")).unwrap();
    let parsed: toml::Value = toml::from_str(&manifest).unwrap();
    assert_eq!(parsed["package"]["name"].as_str(), Some("demo-zivid"));
    assert_eq!(
        parsed["dependencies"]["demo-camera"].as_str(),
        Some("=1.0.0")
    );
    assert_eq!(
        parsed["dependencies"]["framework-sdk"].as_str(),
        Some("=0.1.0")
    );
    assert!(distribution.join("src/lib.rs").is_file());
    assert!(distribution.join("src/bindings.rs").is_file());
    assert!(generate().status.success());
    assert_eq!(
        fs::read_to_string(distribution.join("Cargo.toml")).unwrap(),
        manifest
    );
    fs::write(
        distribution.join("Cargo.toml"),
        "[package]\nname = \"hand-written\"\n",
    )
    .unwrap();
    assert!(!generate().status.success());
    assert_eq!(
        fs::read_to_string(distribution.join("Cargo.toml")).unwrap(),
        "[package]\nname = \"hand-written\"\n"
    );
}

#[test]
fn python_distribution_output_contains_only_exact_direct_dependencies_and_protects_owned_files() {
    let temp = TempDirectory::new();
    let root = temp.0.join("root.framework");
    let dep = temp.0.join("dep.framework");
    let leaf = temp.0.join("leaf.framework");
    let unrelated = temp.0.join("other.framework");
    fs::write(&leaf, "package a:leaf@1.2.3; type bytes = list<u8>;").unwrap();
    fs::write(&dep, "package a:dep@2.0.0-rc.1; use a:leaf@1.2.3{bytes}; interface camera { capture: func() -> bytes; }").unwrap();
    fs::write(
        &root,
        "package a:root@3.0.0; use a:dep@2.0.0-rc.1{camera}; behaviour device implements camera;",
    )
    .unwrap();
    fs::write(&unrelated, "package a:unrelated@1.0.0; service unrelated;").unwrap();
    let directory = temp.0.join("distribution");
    let generate = || {
        command()
            .arg("generate-python")
            .arg(&root)
            .arg(&unrelated)
            .arg(&dep)
            .arg(&leaf)
            .arg("--distribution-dir")
            .arg(&directory)
            .output()
            .unwrap()
    };
    let result = generate();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let manifest_path = directory.join("pyproject.toml");
    let source_path = directory.join("src/a_root/_bindings.py");
    let manifest = fs::read_to_string(&manifest_path).unwrap();
    let source = fs::read_to_string(&source_path).unwrap();
    let parsed: toml::Value = toml::from_str(&manifest).unwrap();
    let dependencies = parsed["project"]["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        dependencies,
        ["framework-world-sdk==0.1.0", "a-dep==2.0.0rc1"]
    );
    assert!(source.contains("from a_dep._bindings import"));
    assert!(directory.join("src/a_root/__init__.py").is_file());
    assert!(directory.join("src/a_root/py.typed").is_file());
    assert!(generate().status.success());
    assert_eq!(fs::read_to_string(&manifest_path).unwrap(), manifest);
    assert_eq!(fs::read_to_string(&source_path).unwrap(), source);

    fs::write(&source_path, "developer-owned code").unwrap();
    // Change the root version so a premature manifest write would be observable.
    fs::write(
        &root,
        "package a:root@3.0.1; use a:dep@2.0.0-rc.1{camera}; behaviour device implements camera;",
    )
    .unwrap();
    assert!(!generate().status.success());
    assert_eq!(
        fs::read_to_string(&source_path).unwrap(),
        "developer-owned code"
    );
    assert_eq!(fs::read_to_string(&manifest_path).unwrap(), manifest);

    fs::write(&source_path, source).unwrap();
    fs::write(&manifest_path, "[project]\nname = \"hand-written\"\n").unwrap();
    assert!(!generate().status.success());
    assert_eq!(
        fs::read_to_string(&manifest_path).unwrap(),
        "[project]\nname = \"hand-written\"\n"
    );
}
