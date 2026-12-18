use framework_sdk::{
    EncodingLimits, EntityId, SchemaContext, SchemaRow, Value, ValueType,
    schema::{self, MemberKind},
};
use serde_json::Value as Json;
use sha2::{Digest, Sha256};

fn canonical(schema: &Json) -> Vec<u8> {
    serde_json::to_vec(schema).unwrap()
}
fn fingerprint(bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"framework-schema-sha256-v0.1\0");
    hash.update(bytes);
    format!("sha256:{:x}", hash.finalize())
}
fn load(value: &Json) -> Result<schema::SchemaPackages, framework_sdk::MetadataError> {
    let bytes = canonical(value);
    let hash = fingerprint(&bytes);
    schema::from_rows(&[SchemaRow {
        package: value["package"].as_str().unwrap(),
        fingerprint: &hash,
        canonical: &bytes,
    }])
}
fn fixture() -> Json {
    serde_json::from_str::<Json>(include_str!("fixtures/values.json")).unwrap()["packages"][0]["schema"].clone()
}

#[test]
fn all_shared_vectors_round_trip_without_a_core_or_compiler() {
    let packages = load(&fixture()).unwrap();
    let mut context = SchemaContext::new().unwrap();
    context.install_packages(&packages).unwrap();
    let codec = context.value_codec(EncodingLimits::default()).unwrap();
    let declaration = context
        .declarations()
        .find(|d| d.name == "vectors")
        .unwrap();
    let vectors: Json = serde_json::from_str(include_str!("fixtures/vectors.json")).unwrap();
    let vectors = vectors["vectors"].as_array().unwrap();
    assert_eq!(vectors.len(), 58);
    for vector in vectors {
        let field = declaration
            .members
            .iter()
            .find(|m| m.name == vector["field"].as_str().unwrap())
            .unwrap();
        let MemberKind::Field { value: ty } = &field.definition else {
            panic!("expected field")
        };
        let hex = vector["hex"].as_str().unwrap();
        let bytes: Vec<_> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let value = codec.decode(ty, &bytes).unwrap();
        assert_eq!(
            codec.encode(ty, &value).unwrap(),
            bytes,
            "{}",
            vector["name"]
        );
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(codec.decode(ty, &trailing).is_err());
    }
}

#[test]
fn detached_metadata_rejects_tampering_invalid_graphs_and_limits() {
    let original = fixture();
    let bytes = canonical(&original);
    let hash = fingerprint(&bytes);
    assert!(
        schema::from_rows(&[SchemaRow {
            package: original["package"].as_str().unwrap(),
            fingerprint: &hash,
            canonical: b"{}"
        }])
        .is_err()
    );
    let mut bad = original.clone();
    bad["declarations"][0]["implements"] = serde_json::json!(["missing:other@1.0.0/api"]);
    assert!(load(&bad).is_err());
    let mut bad = original.clone();
    let declaration = bad["declarations"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|d| d["name"] == "vectors")
        .unwrap();
    declaration["members"][0]["name"] = serde_json::json!("INVALID");
    assert!(load(&bad).is_err());
    let mut bad = original.clone();
    bad["unknown"] = serde_json::json!(true);
    assert!(load(&bad).is_err());
    let mut bad = original;
    bad["dependencies"] =
        serde_json::json!([{"package":"missing:other@1.0.0","fingerprint":"sha256:missing"}]);
    assert!(load(&bad).is_err());
    let bytes = vec![0; 16 * 1024 * 1024 + 1];
    assert!(
        schema::from_rows(&[SchemaRow {
            package: "test:limit@1.0.0",
            fingerprint: "",
            canonical: &bytes
        }])
        .is_err()
    );
}

#[test]
fn references_are_client_context_scoped_and_untrusted_values_are_bounded() {
    let first = SchemaContext::new().unwrap();
    let second = SchemaContext::new().unwrap();
    let entity = first.entity_address(EntityId::from_u64(1).unwrap());
    let ty = ValueType::Primitive("entity-ref".into());
    let codec = first.value_codec(EncodingLimits::default()).unwrap();
    let bytes = codec.encode(&ty, &Value::EntityRef(entity)).unwrap();
    let other = second.value_codec(EncodingLimits::default()).unwrap();
    assert!(other.encode(&ty, &Value::EntityRef(entity)).is_err());
    assert_ne!(other.decode(&ty, &bytes).unwrap(), Value::EntityRef(entity));
    assert!(codec.decode(&ty, &[0]).is_err());
    assert!(
        codec
            .decode(&ValueType::Stream(Box::new(ty)), &[1])
            .is_err()
    );
    assert!(
        first
            .value_codec(EncodingLimits {
                max_depth: 129,
                ..Default::default()
            })
            .is_err()
    );
}

#[test]
fn canonical_contracts_validate_inherited_calls_and_transitive_stream_rules() {
    let contract = serde_json::json!({"format":"framework-schema-ir-v0.1","package":"test:api@1.0.0","dependencies":[],"declarations":[
        {"id":"test:api@1.0.0/api","name":"api","kind":"interface","implements":[],"members":[

            {"name":"pull","kind":"function","parameters":[],"result":{"kind":"named","value":"test:api@1.0.0/chunks"}}
        ]},
        {"id":"test:api@1.0.0/chunks","name":"chunks","kind":"type","implements":[],"members":[{"name":"chunks","kind":"alias","value":{"kind":"stream","value":{"kind":"primitive","value":"u64"}}}]},
        {"id":"test:api@1.0.0/device","name":"device","kind":"behaviour","implements":["test:api@1.0.0/api"],"members":[]},
        {"id":"test:api@1.0.0/state","name":"state","kind":"component","implements":[],"members":[{"name":"count","kind":"field","value":{"kind":"primitive","value":"u64"}}]}
    ]});
    let packages = load(&contract).unwrap();
    let mut context = SchemaContext::new().unwrap();
    context.install_packages(&packages).unwrap();
    let method =
        framework_sdk::wire::MethodSchema::resolve(&context, "test:api@1.0.0/device", "pull")
            .unwrap();
    assert_eq!(
        method.stream_elements(&context).unwrap(),
        [&ValueType::Primitive("u64".into())]
    );
    let mut bad = contract.clone();
    bad["declarations"][3]["members"][0]["value"] =
        serde_json::json!({"kind":"named","value":"test:api@1.0.0/chunks"});
    assert!(load(&bad).is_err());
    let mut bad = contract.clone();
    bad["declarations"][1]["members"][0]["value"] =
        serde_json::json!({"kind":"named","value":"test:api@1.0.0/chunks"});
    assert!(load(&bad).is_err());
    let mut bad = contract.clone();
    bad["declarations"][2]["members"] =
        serde_json::json!([{"name":"pull","kind":"function","parameters":[],"result":null}]);
    assert!(load(&bad).is_err());
    let mut bad = contract;
    bad["declarations"][0]["implements"] = serde_json::json!(["test:api@1.0.0/api"]);
    assert!(load(&bad).is_err());
}

#[test]
fn protocol_envelopes_conform_to_pinned_wire_bytes_without_a_runtime() {
    use framework_sdk::protocol::{Kind, Protocol, op, tuple, types};
    let protocol = Protocol::new(4096).unwrap();
    // Contract: [version=1, request=0, id=1, world=some(1), create-entity=4, body=h'80'].
    let bytes = [0x86, 1, 0, 1, 0x81, 1, 4, 0x41, 0x80];
    let request = protocol
        .request(
            1,
            Some(1),
            op::CREATE_ENTITY,
            &types(vec![]),
            &tuple(vec![]),
        )
        .unwrap();
    assert_eq!(protocol.encode(&request).unwrap(), bytes);
    let decoded = protocol.decode(&bytes).unwrap();
    assert_eq!(
        (
            decoded.version,
            decoded.kind,
            decoded.id,
            decoded.world,
            decoded.operation
        ),
        (1, Kind::Request, 1, Some(1), 4)
    );
    assert_eq!(decoded.body, [0x80]);
    for end in 0..bytes.len() {
        assert!(protocol.decode(&bytes[..end]).is_err());
    }
    let mut trailing = bytes.to_vec();
    trailing.push(0);
    assert!(protocol.decode(&trailing).is_err());
}
