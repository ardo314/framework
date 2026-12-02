mod common;

use common::TempDirectory;
use framework_schema::{SchemaSource, compile_packages, generate_rust};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

const VALUES: &str = include_str!("../../../conformance/schemas/rust/values.framework");
const HOST: &str = r#"
pub struct TestHost;
impl generated::__framework::Host for TestHost {
    type EntityAddress = usize;
    type BehaviourAddress = usize;
    type ServiceAddress = usize;
    type Blob = Vec<u8>;
    type Stream<T> = std::vec::IntoIter<T>;
    type Error = ();
    type BehaviourContext = usize;
    type ServiceContext = String;
}
"#;

fn generate(texts: &[&str]) -> String {
    let sources: Vec<_> = texts
        .iter()
        .map(|text| SchemaSource {
            name: "fixture.framework",
            text,
        })
        .collect();
    generate_rust(&compile_packages(&sources).unwrap())
}

struct Fixture(TempDirectory);

impl Fixture {
    fn new(generated: &str) -> Self {
        let temp = TempDirectory::new();
        fs::write(temp.0.join("bindings.rs"), generated).unwrap();
        Self(temp)
    }

    fn compile(&self, extra: &str, test: bool) -> (Output, PathBuf) {
        let source = self.0.0.join("fixture.rs");
        fs::write(
            &source,
            format!("pub mod generated {{ include!(\"bindings.rs\"); }}\n{extra}"),
        )
        .unwrap();
        let mut command = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
        command.args([
            "--edition",
            "2024",
            "--crate-name",
            "generated_fixture",
            "-D",
            "warnings",
        ]);
        let output = if test {
            command.arg("--test");
            self.0
                .0
                .join(format!("fixture-tests{}", std::env::consts::EXE_SUFFIX))
        } else {
            command.args(["--crate-type", "lib", "--emit", "metadata"]);
            self.0.0.join("fixture.rmeta")
        };
        (
            command
                .arg(&source)
                .arg("-o")
                .arg(&output)
                .output()
                .unwrap(),
            output,
        )
    }

    fn assert_compiles(&self, extra: &str) {
        let (output, _) = self.compile(extra, false);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn generated_values_contracts_and_references_compile_and_execute_without_dependencies() {
    let generated = generate(&[VALUES]);
    assert!(
        !generated.contains('\r'),
        "generated source must use LF on every platform"
    );
    let fixture = Fixture::new(&generated);
    let (built, executable) = fixture.compile(
        include_str!("../../../conformance/schemas/rust/smoke.rs"),
        true,
    );
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let run = Command::new(executable).output().unwrap();
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn generated_type_system_rejects_erased_aliases_wrong_reference_kinds_and_invalid_upcasts() {
    let fixture = Fixture::new(&generate(&[VALUES]));
    for (extra, expected) in [
        (
            "pub fn wrong() { let _: generated::test_bindings_v1_0_0::values::Distance = 1.0; }",
            "Distance",
        ),
        (
            "pub fn wrong(value: generated::__framework::BehaviourRef<TestHost, generated::test_bindings_v1_0_0::sensor::Type>) -> generated::__framework::ServiceRef<TestHost, generated::test_bindings_v1_0_0::sensor::Type> { value }",
            "mismatched types",
        ),
        (
            "pub fn wrong(value: generated::__framework::BehaviourRef<TestHost, generated::test_bindings_v1_0_0::simulated::Type>) { let _ = value.upcast::<generated::test_bindings_v1_0_0::values::Type>(); }",
            "Implements",
        ),
        (
            "pub fn wrong(value: generated::__framework::BehaviourRef<TestHost, generated::test_bindings_v1_0_0::sensor::Type>) { let _ = value.upcast::<generated::test_bindings_v1_0_0::simulated::Type>(); }",
            "Implements",
        ),
        (
            "pub struct Missing; impl generated::test_bindings_v1_0_0::simulated::Implementation<TestHost> for Missing { async fn recalibrate(_: usize, _: i32) -> Result<u64, ()> { Ok(0) } }",
            "Calls",
        ),
        (
            "pub fn wrong() { let _: <generated::test_bindings_v1_0_0::sensor::events::Changed as generated::__framework::Event<TestHost>>::Payload = true; }",
            "Point",
        ),
    ] {
        let (output, _) = fixture.compile(&format!("{HOST}\n{extra}"), false);
        assert!(
            !output.status.success(),
            "invalid code unexpectedly compiled: {extra}"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{extra}\n{stderr}");
    }
}

#[test]
fn rust_keywords_shadowed_builtins_and_generated_names_compile_without_warnings() {
    let source = r#"
        package self:crate@1.0.0;
        interface type {
            record type { type: string, self: u32, crate: bool, super: char, match: u8 }
            record type2 { value: u8 }
            record self { value: u8 }
            record self2 { value: u8 }
            record calls { value: u8 }
            record implementation { value: u8 }
            record string { value: string }
            record vec { values: list<u8> }
        }
    "#;
    // `string` is a reserved IDL primitive, unlike Rust's `Vec` prelude name.
    let source = source.replace("record string", "record option-type");
    let keyword_fields = "as async await break const continue dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return static struct trait true type unsafe use where while abstract become box do final gen macro override priv try typeof unsized virtual yield self super crate";
    let fields = keyword_fields
        .split_whitespace()
        .map(|word| format!("{word}: bool"))
        .collect::<Vec<_>>()
        .join(",");
    let source = format!(
        "{source}\ncomponent super {{ {fields} }} interface impl {{ match: func(self: u8, type: bool, context: u8); async: func(); gen: func(); use: func(); }}"
    );
    let generated = generate(&[&source]);
    assert!(generated.contains("pub struct Type3"));
    assert!(generated.contains("pub struct Type2"));
    assert!(generated.contains("pub struct Self3"));
    Fixture::new(&generated).assert_compiles("");
}

#[test]
fn colliding_package_names_and_versions_remain_distinct_rust_modules() {
    let a = "package a-b:c@1.0.0; interface values { type alias = u8; }";
    let b = "package a:b-c@1.0.0; interface values { type alias = u8; }";
    let upper = "package a:case@1.0.0+A; component value { x: u8 }";
    let lower = "package a:case@1.0.0+a; component value { x: u16 }";
    let generated = generate(&[a, b, upper, lower]);
    Fixture::new(&generated).assert_compiles("");
    assert!(generated.contains("pub mod a_b_c_v1_0_0 {"));
    assert!(generated.contains("pub mod a_b_c_v1_0_0_2 {"));
    assert!(generated.contains("pub mod a_case_v1_0_0_a {"));
    assert!(generated.contains("pub mod a_case_v1_0_0_a_2 {"));
    assert_eq!(generated, generate(&[lower, b, upper, a]));
}

#[test]
fn linked_handoff_and_diamond_fixtures_generate_compilable_inherited_contracts() {
    let types = include_str!("../../../conformance/schemas/linked/types.framework");
    let api = include_str!("../../../conformance/schemas/linked/api.framework");
    let device = include_str!("../../../conformance/schemas/linked/device.framework");
    let left = "package test:left@1.0.0; interface left implements demo:api/sensor@1.0.0;";
    let right = "package test:right@1.0.0; interface right implements demo:api/sensor@1.0.0;";
    let bottom = "package test:bottom@1.0.0; behaviour bottom implements test:left/left@1.0.0, test:right/right@1.0.0;";
    let generated = generate(&[types, api, device, left, right, bottom]);
    Fixture::new(&generated).assert_compiles(HOST);
    let handoff = include_str!("../../../examples/schemas/sensors.framework");
    Fixture::new(&generate(&[handoff])).assert_compiles("");
    let consumer = "package test:consumer@1.0.0; component item { use test:bindings/values@1.0.0.{handle, batch}; value: handle } interface imported { use test:bindings/values@1.0.0.{batch}; send: func(value: batch); }";
    Fixture::new(&generate(&[VALUES, consumer])).assert_compiles("");
    Fixture::new(&generate(&["package test:empty@1.0.0; component empty; interface values { flags none {} record empty {} } system empty-system; relationship empty-relationship;"])).assert_compiles("");
    assert_eq!(
        generated,
        generate(&[bottom, right, left, device, api, types])
    );
}

#[test]
fn rust_cli_matches_library_output_and_protects_source_files() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/schemas/rust/values.framework");
    let output = Command::new(env!("CARGO_BIN_EXE_framework-schema"))
        .arg("generate-rust")
        .arg(&root)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        generate(&[VALUES])
    );
    let temp = TempDirectory::new();
    let source = temp.0.join("source.framework");
    fs::write(&source, VALUES).unwrap();
    let overwritten = Command::new(env!("CARGO_BIN_EXE_framework-schema"))
        .arg("generate-rust")
        .arg(&source)
        .arg("--output")
        .arg(&source)
        .output()
        .unwrap();
    assert!(!overwritten.status.success());
    assert_eq!(fs::read_to_string(&source).unwrap(), VALUES);
    let output_path = temp.0.join("bindings.rs");
    let written = Command::new(env!("CARGO_BIN_EXE_framework-schema"))
        .arg("generate-rust")
        .arg(&source)
        .arg("--output")
        .arg(&output_path)
        .output()
        .unwrap();
    assert!(written.status.success());
    assert!(written.stdout.is_empty());
    assert_eq!(
        fs::read_to_string(&output_path).unwrap(),
        generate(&[VALUES])
    );
    fs::write(
        &source,
        "package test:invalid@1.0.0; component x { v: unknown }",
    )
    .unwrap();
    let before = fs::read(&output_path).unwrap();
    let invalid = Command::new(env!("CARGO_BIN_EXE_framework-schema"))
        .arg("generate-rust")
        .arg(&source)
        .arg("--output")
        .arg(&output_path)
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert_eq!(fs::read(&output_path).unwrap(), before);
}
