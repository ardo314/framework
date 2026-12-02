use std::{fs, path::PathBuf, process::Command};

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn new() -> Self {
        // Each test owns a distinct directory even when tests execute concurrently.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "framework-schema-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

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
