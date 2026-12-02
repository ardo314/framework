use framework_schema::{PackageError, SchemaSource, compile_packages};

const TYPES: &str = include_str!("../../../conformance/schemas/linked/types.framework");
const API: &str = include_str!("../../../conformance/schemas/linked/api.framework");
const DEVICE: &str = include_str!("../../../conformance/schemas/linked/device.framework");

#[test]
fn canonical_bytes_and_dependency_fingerprints_match_independently_verified_golden_vectors() {
    let linked = compile_packages(&sources(&[TYPES, API, DEVICE])).unwrap();
    for (identity, canonical, fingerprint) in [
        (
            "demo:types@1.0.0",
            include_bytes!("../../../conformance/schemas/linked/types.canonical.json").as_slice(),
            include_str!("../../../conformance/schemas/linked/types.sha256"),
        ),
        (
            "demo:api@1.0.0",
            include_bytes!("../../../conformance/schemas/linked/api.canonical.json").as_slice(),
            include_str!("../../../conformance/schemas/linked/api.sha256"),
        ),
        (
            "demo:device@1.0.0",
            include_bytes!("../../../conformance/schemas/linked/device.canonical.json").as_slice(),
            include_str!("../../../conformance/schemas/linked/device.sha256"),
        ),
    ] {
        let package = linked.package(identity).unwrap();
        assert_eq!(package.canonical_bytes(), canonical, "{identity}");
        assert_eq!(package.fingerprint(), fingerprint.trim(), "{identity}");
    }
}

fn sources<'a>(texts: &'a [&'a str]) -> Vec<SchemaSource<'a>> {
    texts
        .iter()
        .map(|text| SchemaSource {
            name: "test.framework",
            text,
        })
        .collect()
}

#[test]
fn links_cross_package_types_contracts_and_typed_references() {
    let linked = compile_packages(&sources(&[DEVICE, API, TYPES])).unwrap();
    assert_eq!(linked.packages().len(), 3);
    let sensor = &linked
        .package("demo:api@1.0.0")
        .unwrap()
        .schema()
        .declarations[0];
    let json = serde_json::to_string(sensor).unwrap();
    assert!(json.contains("demo:types@1.0.0/values/reading"));
    assert!(!json.contains("uses"));
    let device = linked.package("demo:device@1.0.0").unwrap();
    assert_eq!(device.schema().dependencies.len(), 1);
    assert_eq!(device.schema().dependencies[0].package, "demo:api@1.0.0");
    let json = linked.to_json().unwrap();
    assert!(json.contains("demo:api@1.0.0/sensor"));
    assert!(json.contains("demo:api@1.0.0/storage"));
    assert!(!json.contains("test.framework"));
}

#[test]
fn input_order_file_names_whitespace_and_import_aliases_do_not_affect_fingerprints() {
    let renamed_api = API
        .replace(".{reading}", ".{reading as sample}")
        .replace("-> reading", "-> sample")
        .replace("value: reading", "value: sample");
    let first = compile_packages(&sources(&[TYPES, API, DEVICE])).unwrap();
    let second = compile_packages(&[
        SchemaSource {
            name: "moved-device.framework",
            text: DEVICE,
        },
        SchemaSource {
            name: "moved-api.framework",
            text: &renamed_api,
        },
        SchemaSource {
            name: "moved-types.framework",
            text: &format!("// comment\n{TYPES}"),
        },
    ])
    .unwrap();
    assert_eq!(first.to_json().unwrap(), second.to_json().unwrap());
}

#[test]
fn dependency_definition_changes_propagate_transitively_but_unrelated_packages_do_not() {
    let changed = TYPES.replace("u32", "u64");
    let original = compile_packages(&sources(&[TYPES, API, DEVICE])).unwrap();
    let replacement = compile_packages(&sources(&[&changed, API, DEVICE])).unwrap();
    for package in ["demo:types@1.0.0", "demo:api@1.0.0", "demo:device@1.0.0"] {
        assert_ne!(
            original.package(package).unwrap().fingerprint(),
            replacement.package(package).unwrap().fingerprint()
        );
    }
    let extended = compile_packages(&sources(&[
        TYPES,
        API,
        DEVICE,
        "package unrelated:empty@1.0.0;",
    ]))
    .unwrap();
    for package in original.packages() {
        assert_eq!(
            package.fingerprint(),
            extended
                .package(&package.schema().package)
                .unwrap()
                .fingerprint()
        );
    }
}

#[test]
fn deduplicates_semantically_equivalent_definitions_but_rejects_conflicts() {
    let same_api = API
        .replace(".{reading}", ".{reading as sample}")
        .replace("-> reading", "-> sample")
        .replace("value: reading", "value: sample");
    let linked = compile_packages(&sources(&[TYPES, API, &same_api, DEVICE, TYPES])).unwrap();
    assert_eq!(linked.packages().len(), 3);
    let changed = TYPES.replace("u32", "u64");
    let error = compile_packages(&[
        SchemaSource {
            name: "first.framework",
            text: TYPES,
        },
        SchemaSource {
            name: "second.framework",
            text: &changed,
        },
    ])
    .unwrap_err();
    assert!(
        matches!(error, PackageError::ConflictingDefinitions { ref package, ref first_source, ref second_source }
        if package == "demo:types@1.0.0" && first_source == "first.framework" && second_source == "second.framework")
    );
    // Conflicting empty/nonempty definitions still identify the first source.
    let error = compile_packages(&sources(&[
        "package a:b@1.0.0;",
        "package a:b@1.0.0; component x;",
    ]))
    .unwrap_err();
    assert!(matches!(error, PackageError::ConflictingDefinitions { .. }));
}

#[test]
fn coexisting_versions_resolve_exactly_and_never_substitute_compatible_versions() {
    let v2 = TYPES.replace("@1.0.0", "@2.0.0").replace("u32", "u64");
    let consumer = "package demo:both@1.0.0; component data { use demo:types/values@1.0.0.{reading as old}; use demo:types/values@2.0.0.{reading as new}; old: old, new: new }";
    let linked = compile_packages(&sources(&[TYPES, &v2, consumer])).unwrap();
    let consumer = linked.package("demo:both@1.0.0").unwrap();
    assert_eq!(consumer.schema().dependencies.len(), 2);
    let json = String::from_utf8(consumer.canonical_bytes().to_vec()).unwrap();
    assert!(json.contains("demo:types@1.0.0/values/reading"));
    assert!(json.contains("demo:types@2.0.0/values/reading"));
    let error = compile_packages(&sources(&[&v2, API])).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("missing exact dependency package `demo:types@1.0.0`")
    );
}

#[test]
fn rejects_package_cycles_even_without_a_value_type_cycle() {
    let first =
        "package demo:a@1.0.0; interface a { use demo:b/b@1.0.0.{v as other}; type v = u8; }";
    let second =
        "package demo:b@1.0.0; interface b { use demo:a/a@1.0.0.{v as other}; type v = u8; }";
    let error = compile_packages(&sources(&[first, second])).unwrap_err();
    assert!(error.to_string().contains("package dependency cycle"));
    // Explicit qualification of one's own package is not a dependency edge.
    compile_packages(&sources(&["package demo:a@1.0.0; interface a { type v = u8; } component c { use demo:a/a@1.0.0.{v}; value: v }"])).unwrap();
}

#[test]
fn diagnostics_identify_the_correct_source_for_parse_and_semantic_errors() {
    for text in [
        "package demo:broken@1.0.0; ?",
        "package demo:broken@1.0.0; component x { value: unknown }",
    ] {
        let error = compile_packages(&[
            SchemaSource {
                name: "good.framework",
                text: TYPES,
            },
            SchemaSource {
                name: "bad.framework",
                text,
            },
        ])
        .unwrap_err();
        assert!(error.to_string().starts_with("bad.framework:1:"), "{error}");
    }
    let broken_api = API.replace(".{reading}", ".{missing}");
    let error = compile_packages(&[
        SchemaSource {
            name: "types.framework",
            text: TYPES,
        },
        SchemaSource {
            name: "api.framework",
            text: &broken_api,
        },
    ])
    .unwrap_err();
    assert!(error.to_string().starts_with("api.framework:4:"), "{error}");
    assert!(error.to_string().contains("unknown imported value type"));
    assert!(matches!(
        compile_packages(&[]),
        Err(PackageError::NoSources)
    ));
}

#[test]
fn validates_inherited_collisions_reference_kinds_and_stream_state_across_packages() {
    let api = "package a:api@1.0.0; interface base { call: func(); } interface values { type live = stream<u8>; } service storage;";
    for (consumer, reason) in [
        (
            "interface child implements a:api/base@1.0.0 { call: func(); }",
            "shadows",
        ),
        (
            "component data { r: behaviour-ref<a:api/storage@1.0.0> }",
            "wrong declaration kind",
        ),
        (
            "component data { use a:api/values@1.0.0.{live}; x: option<live> }",
            "streams are not allowed",
        ),
        (
            "behaviour b implements a:api/storage@1.0.0;",
            "not an interface",
        ),
    ] {
        let source = format!("package a:consumer@1.0.0; {consumer}");
        let error = compile_packages(&sources(&[api, &source])).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }
    let left = "package a:left@1.0.0; interface left implements a:api/base@1.0.0;";
    let right = "package a:right@1.0.0; interface right implements a:api/base@1.0.0;";
    let diamond = "package a:diamond@1.0.0; interface both implements a:left/left@1.0.0, a:right/right@1.0.0;";
    compile_packages(&sources(&[api, left, right, diamond])).unwrap();
}

#[test]
fn supports_exact_prerelease_and_build_metadata_paths_and_rejects_unpinned_paths() {
    let types = TYPES.replace("@1.0.0", "@1.2.3-rc.1+build.2");
    let api = API.replace("@1.0.0", "@1.2.3-rc.1+build.2");
    compile_packages(&sources(&[&types, &api])).unwrap();
    for path in [
        "demo:types/values",
        "demo:types/values@1.0",
        "demo:types/values@01.0.0",
        "demo:types/values@1.0.0.4",
    ] {
        let consumer = format!("package a:b@1.0.0; interface a {{ use {path}.{{reading}}; }}");
        assert!(
            compile_packages(&sources(&[TYPES, &consumer])).is_err(),
            "{path}"
        );
    }
}

#[test]
fn ordered_fields_cases_and_nominal_versions_remain_identity_significant() {
    let source = "package a:b@1.0.0; interface t { record r { x: u8, y: u16 } enum e { a, b } flags f { x, y } variant v { a(u8), b(u16) } }";
    let original = compile_packages(&sources(&[source])).unwrap();
    let hash = original.packages()[0].fingerprint();
    for changed in [
        source.replace("x: u8, y: u16", "y: u16, x: u8"),
        source.replace("{ a, b }", "{ b, a }"),
        source.replace("{ x, y }", "{ y, x }"),
        source.replace("a(u8), b(u16)", "b(u16), a(u8)"),
        source.replace("@1.0.0", "@1.0.1"),
    ] {
        assert_ne!(
            hash,
            compile_packages(&sources(&[&changed])).unwrap().packages()[0].fingerprint()
        );
    }
}

#[test]
fn every_truncated_external_path_example_is_valid_or_a_named_diagnostic() {
    for (offset, _) in API.char_indices() {
        let _ = compile_packages(&sources(&[TYPES, &API[..offset]]));
    }
}

#[test]
fn long_package_dependency_chains_are_processed_iteratively() {
    let mut owned = vec!["package demo:p0@1.0.0; interface base;".to_owned()];
    for i in 1..300 {
        owned.push(format!(
            "package demo:p{i}@1.0.0; interface base implements demo:p{}/base@1.0.0;",
            i - 1
        ));
    }
    let sources: Vec<_> = owned
        .iter()
        .map(|text| SchemaSource {
            name: "chain.framework",
            text,
        })
        .collect();
    let compiled = compile_packages(&sources).unwrap();
    assert_eq!(compiled.packages().len(), 300);
    assert!(compiled.package("demo:p299@1.0.0").is_some());
}
