mod common;

use common::TempDirectory;
use std::{fs, path::PathBuf, process::Command};

fn command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_framework-schema"))
}

#[test]
fn cli_checks_and_compiles_the_example_to_stdout_or_file() {
    let input =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/schemas/sensors.framework");
    let checked = command().arg("check").arg(&input).output().unwrap();
    assert!(checked.status.success());
    assert!(checked.stdout.is_empty());
    let stdout = command().arg("compile").arg(&input).output().unwrap();
    assert!(stdout.status.success());
    let artifact: serde_json::Value = serde_json::from_slice(&stdout.stdout).unwrap();
    assert_eq!(artifact["package"], "robotics:sensors@1.0.0");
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
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/schemas/linked");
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
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/schemas/linked");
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
        .arg(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../conformance/rust/tests/fixtures/sdk.framework"),
        )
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
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/schemas/linked");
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
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../conformance/schemas/python/world.framework"),
        )
        .arg(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../conformance/schemas/python/streams.framework"),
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
    fs::write(
        &base,
        "package demo:types@1.0.0; interface values { type reading = u32; }",
    )
    .unwrap();
    fs::write(
        &consumer,
        "package demo:api@1.0.0; interface api { use demo:types/values@2.0.0.{reading}; }",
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
    assert!(error.contains("api.framework:1:"));
    assert!(error.contains("missing exact dependency"));
    assert_eq!(
        fs::read_to_string(&output).unwrap(),
        "preserve existing artifact"
    );
    fs::write(
        &consumer,
        "package demo:api@1.0.0; interface api { use demo:types/values@1.0.0.{reading}; }",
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
    let input = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/rust/tests/fixtures/sdk.framework");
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
    assert!(!text.contains("SCHEMA_SOURCES"));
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
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/schemas/typescript");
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
    assert!(text.contains("echo(arg0: test_typescript_stream_values_v1_0_0.values.Packet, options: _fw.InvokeOptions = {}): _fw.GeneratedStreamCall<test_typescript_stream_values_v1_0_0.values.Packet>"));
    assert!(text.contains("context: _fw.GeneratedStreamCallContext"));
    assert!(text.contains("_fw.Stream<test_typescript_stream_values_v1_0_0.values.Reading>"));
    assert!(text.contains("async progress(options: _fw.InvokeOptions = {}): Promise<bigint>"));
    assert!(!text.contains(": never"));
}
