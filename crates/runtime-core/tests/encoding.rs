use framework_runtime_core::{EncodingError, EncodingLimits, Value, World, WorldId, WorldStore};
use framework_schema::{MemberKind, SchemaSource, ValueType, compile_packages};
use serde_json::Value as Json;

const SCHEMA: &str = include_str!("../../../conformance/encoding/values.framework");
const VECTORS: &str = include_str!("../../../conformance/encoding/vectors.json");

fn setup() -> (WorldStore, WorldId) {
    let schemas = compile_packages(&[SchemaSource {
        name: "values.framework",
        text: SCHEMA,
    }])
    .unwrap();
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    let world = store.world_mut(id).unwrap();
    world.install_packages(&schemas).unwrap();
    world.create_entity().unwrap();
    (store, id)
}
fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}
fn ty(world: &World, name: &str) -> ValueType {
    let field = world
        .declaration("t:e@1.0.0/vectors")
        .unwrap()
        .members
        .iter()
        .find(|f| f.name == name)
        .unwrap();
    let MemberKind::Field { value } = &field.definition else {
        panic!("field expected")
    };
    value.clone()
}
fn value(node: &Json, world: &World) -> Value {
    let (tag, v) = node.as_object().unwrap().iter().next().unwrap();
    let text = || v.as_str().unwrap();
    let payload = |v: &Json| {
        if v.is_null() {
            None
        } else {
            Some(Box::new(value(v, world)))
        }
    };
    let entity = || {
        world
            .entities()
            .find(|e| e.id().to_string() == "1")
            .unwrap()
    };
    match tag.as_str() {
        "bool" => Value::Bool(v.as_bool().unwrap()),
        "u8" => Value::U8(text().parse().unwrap()),
        "u16" => Value::U16(text().parse().unwrap()),
        "u32" => Value::U32(text().parse().unwrap()),
        "u64" => Value::U64(text().parse().unwrap()),
        "s8" => Value::S8(text().parse().unwrap()),
        "s16" => Value::S16(text().parse().unwrap()),
        "s32" => Value::S32(text().parse().unwrap()),
        "s64" => Value::S64(text().parse().unwrap()),
        "f32" => Value::F32(f32::from_bits(u32::from_str_radix(text(), 16).unwrap())),
        "f64" => Value::F64(f64::from_bits(u64::from_str_radix(text(), 16).unwrap())),
        "char" => Value::Char(text().chars().next().unwrap()),
        "string" => Value::String(text().into()),
        "bytes" => Value::Bytes(hex(text())),
        "blob" => Value::Blob(world.blob_reference(hex(text()))),
        "list" => Value::List(
            v.as_array()
                .unwrap()
                .iter()
                .map(|v| value(v, world))
                .collect(),
        ),
        "tuple" => Value::Tuple(
            v.as_array()
                .unwrap()
                .iter()
                .map(|v| value(v, world))
                .collect(),
        ),
        "option" => Value::Option(payload(v)),
        "result" => Value::Result(if v["ok"].as_bool().unwrap() {
            Ok(payload(&v["payload"]))
        } else {
            Err(payload(&v["payload"]))
        }),
        "record" => Value::Record(
            v.as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), value(v, world)))
                .collect(),
        ),
        "named" => Value::named(v["id"].as_str().unwrap(), value(&v["value"], world)),
        "enum" => Value::Enum(text().into()),
        "flags" => Value::Flags(
            v.as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().into())
                .collect(),
        ),
        "variant" => Value::Variant {
            case: v["case"].as_str().unwrap().into(),
            payload: payload(&v["payload"]),
        },
        "entity" => Value::EntityRef(entity()),
        "behaviour" => Value::BehaviourRef(
            world
                .behaviour_reference(entity(), v["type"].as_str().unwrap())
                .unwrap(),
        ),
        "service" => Value::ServiceRef(world.service_reference(text()).unwrap()),
        _ => panic!("unknown fixture value {tag}"),
    }
}

#[test]
fn shared_golden_vectors_match_encoder_decoder_and_normalization() {
    let (store, id) = setup();
    let world = store.world(id).unwrap();
    let codec = world.value_codec(EncodingLimits::default()).unwrap();
    let vectors: Json = serde_json::from_str(VECTORS).unwrap();
    for vector in vectors["vectors"].as_array().unwrap() {
        let expected = hex(vector["hex"].as_str().unwrap());
        let ty = ty(world, vector["field"].as_str().unwrap());
        let input = value(&vector["value"], world);
        assert_eq!(
            codec.encode(&ty, &input).unwrap(),
            expected,
            "{}",
            vector["name"]
        );
        let decoded = codec.decode(&ty, &expected).unwrap();
        assert_eq!(
            codec.encode(&ty, &decoded).unwrap(),
            expected,
            "{}",
            vector["name"]
        );
        if !vector["name"].as_str().unwrap().contains("normalization") {
            assert_eq!(decoded, input, "{}", vector["name"]);
        }
    }
}

#[test]
fn malformed_noncanonical_and_wrong_shape_inputs_are_rejected() {
    let (store, id) = setup();
    let world = store.world(id).unwrap();
    let codec = world.value_codec(EncodingLimits::default()).unwrap();
    for (field, bytes) in [
        ("u8-value", "1800"),
        ("u8-value", "190100"),
        ("u8-value", "20"),
        ("s8-value", "1880"),
        ("u16-value", "1a00010000"),
        ("s64-value", "1bffffffffffffffff"),
        ("s64-value", "3bffffffffffffffff"),
        ("text", "61ff"),
        ("text", "63eda080"),
        ("char-value", "60"),
        ("char-value", "626162"),
        ("optional", "f6"),
        ("optional", "820000"),
        ("result", "8100"),
        ("unit", "820000"),
        ("mode", "02"),
        ("access", "820000"),
        ("access", "820200"),
        ("access", "8103"),
        ("payload", "8101"),
        ("payload", "820000"),
        ("payload", "8102"),
        ("bytes", "820001"),
        ("tuple", "80"),
        ("pair", "a0"),
        ("text", "7fff"),
        ("list", "9fff"),
        ("u8-value", "c000"),
        ("f32-value", "f93c00"),
        ("f32-value", "fb3ff0000000000000"),
        ("f32-value", "fa7fc00001"),
        ("f64-value", "fbfff8000000000000"),
        ("entity", "00"),
        ("service", "6178"),
        ("boolean", "f6"),
    ] {
        assert!(
            codec.decode(&ty(world, field), &hex(bytes)).is_err(),
            "{field} {bytes}"
        );
    }
    for vector in serde_json::from_str::<Json>(VECTORS).unwrap()["vectors"]
        .as_array()
        .unwrap()
    {
        let bytes = hex(vector["hex"].as_str().unwrap());
        let ty = ty(world, vector["field"].as_str().unwrap());
        for end in 0..bytes.len() {
            assert!(codec.decode(&ty, &bytes[..end]).is_err());
        }
        let mut trailing = bytes;
        trailing.push(0);
        assert!(codec.decode(&ty, &trailing).is_err());
    }
}

#[test]
fn encoder_limits_and_packed_byte_normalization_are_bounded() {
    let (store, id) = setup();
    let world = store.world(id).unwrap();
    for (limits, field, input) in [
        (
            EncodingLimits {
                max_bytes: 1,
                ..Default::default()
            },
            "text",
            Value::String("a".into()),
        ),
        (
            EncodingLimits {
                max_items: 1,
                ..Default::default()
            },
            "tuple",
            Value::Tuple(vec![Value::U8(0), Value::String("".into())]),
        ),
        (
            EncodingLimits {
                max_depth: 0,
                ..Default::default()
            },
            "optional",
            Value::Option(Some(Box::new(Value::String("".into())))),
        ),
        (
            EncodingLimits {
                max_array_len: 1,
                ..Default::default()
            },
            "tuple",
            Value::Tuple(vec![Value::U8(0), Value::String("".into())]),
        ),
        (
            EncodingLimits {
                max_string_bytes: 0,
                ..Default::default()
            },
            "text",
            Value::String("a".into()),
        ),
    ] {
        assert!(
            world
                .value_codec(limits)
                .unwrap()
                .encode(&ty(world, field), &input)
                .is_err()
        );
    }
    let codec = world
        .value_codec(EncodingLimits {
            max_array_len: 0,
            max_items: 1,
            ..Default::default()
        })
        .unwrap();
    let packed = Value::Bytes(vec![0xa5; 1_000_000]);
    let bytes = codec.encode(&ty(world, "bytes"), &packed).unwrap();
    assert_eq!(codec.decode(&ty(world, "bytes"), &bytes).unwrap(), packed);
    let stream = ValueType::Stream(Box::new(ValueType::Primitive("u8".into())));
    assert!(codec.decode(&stream, &[0]).is_err());
}

#[test]
fn adversarial_prefixes_and_deep_containers_never_panic_or_publish_partial_values() {
    let (store, id) = setup();
    let world = store.world(id).unwrap();
    let codec = world.value_codec(EncodingLimits::default()).unwrap();
    let fields = [
        "boolean",
        "u8-value",
        "u64-value",
        "s64-value",
        "f32-value",
        "f64-value",
        "text",
        "bytes",
        "list",
        "tuple",
        "nested",
        "result",
        "mode",
        "access",
        "payload",
        "pair",
        "entity",
        "behaviour",
        "service",
        "blob",
    ];
    for field in fields {
        let ty = ty(world, field);
        for first in 0..=u8::MAX {
            for suffix in [vec![], vec![0; 8], vec![0xff; 8]] {
                let bytes = [vec![first], suffix].concat();
                if let Ok(value) = codec.decode(&ty, &bytes) {
                    assert_eq!(codec.encode(&ty, &value).unwrap(), bytes);
                }
            }
        }
    }
    let mut nested_type = ValueType::Tuple(vec![]);
    for _ in 0..100 {
        nested_type = ValueType::Option(Box::new(nested_type));
    }
    let mut bytes = vec![0x81; 100];
    bytes.push(0x80);
    assert!(matches!(
        codec.decode(&nested_type, &bytes),
        Err(EncodingError::Limit {
            resource: "depth",
            ..
        })
    ));
    assert_eq!(world.entities().count(), 1);
}

#[test]
fn every_decoder_resource_limit_is_enforced_before_world_mutation() {
    let (store, id) = setup();
    let world = store.world(id).unwrap();
    for (limits, field, bytes) in [
        (
            EncodingLimits {
                max_bytes: 1,
                ..Default::default()
            },
            "text",
            "6161",
        ),
        (
            EncodingLimits {
                max_items: 1,
                ..Default::default()
            },
            "tuple",
            "820060",
        ),
        (
            EncodingLimits {
                max_depth: 0,
                ..Default::default()
            },
            "optional",
            "8160",
        ),
        (
            EncodingLimits {
                max_array_len: 1,
                ..Default::default()
            },
            "tuple",
            "820060",
        ),
        (
            EncodingLimits {
                max_string_bytes: 0,
                ..Default::default()
            },
            "text",
            "6161",
        ),
    ] {
        let codec = world.value_codec(limits).unwrap();
        assert!(matches!(
            codec.decode(&ty(world, field), &hex(bytes)),
            Err(EncodingError::Limit { .. })
        ));
    }
    assert!(
        world
            .value_codec(EncodingLimits {
                max_depth: 129,
                ..Default::default()
            })
            .is_err()
    );
    let codec = world.value_codec(EncodingLimits::default()).unwrap();
    assert!(
        codec
            .decode(&ty(world, "list"), &hex("9bffffffffffffffff"))
            .is_err()
    );
    assert!(
        codec
            .decode(&ty(world, "bytes"), &hex("5bffffffffffffffff"))
            .is_err()
    );
    assert_eq!(world.entities().count(), 1);
    assert_eq!(
        world
            .components(world.entities().next().unwrap())
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn component_field_order_nominal_identity_and_reference_worlds_are_explicit() {
    let (mut store, id) = setup();
    let foreign = store.create_world().unwrap();
    let schemas = compile_packages(&[SchemaSource {
        name: "same.framework",
        text: SCHEMA,
    }])
    .unwrap();
    store
        .world_mut(foreign)
        .unwrap()
        .install_packages(&schemas)
        .unwrap();
    store.world_mut(foreign).unwrap().create_entity().unwrap();
    let world = store.world(id).unwrap();
    let codec = world.value_codec(EncodingLimits::default()).unwrap();
    let component = world.component_type("t:e@1.0.0/ordered").unwrap();
    let record = Value::Record(
        [
            ("a".into(), Value::String("ok".into())),
            ("z".into(), Value::U16(7)),
        ]
        .into(),
    );
    let bytes = codec.encode_component(&component, &record).unwrap();
    assert_eq!(bytes, hex("8207626f6b"));
    assert_eq!(codec.decode_component(&component, &bytes).unwrap(), record);
    assert!(codec.encode(&ty(world, "count"), &Value::U64(7)).is_err());
    let other = store.world(foreign).unwrap();
    let other_codec = other.value_codec(EncodingLimits::default()).unwrap();
    let local_ref = codec.decode(&ty(world, "entity"), &[1]).unwrap();
    let other_ref = other_codec.decode(&ty(world, "entity"), &[1]).unwrap();
    assert_ne!(local_ref, other_ref);
    assert!(codec.encode(&ty(world, "entity"), &other_ref).is_err());
    let dangling = codec
        .decode(&ty(world, "entity"), &hex("1bffffffffffffffff"))
        .unwrap();
    assert_eq!(
        codec.encode(&ty(world, "entity"), &dangling).unwrap(),
        hex("1bffffffffffffffff")
    );
    assert!(other_codec.encode_component(&component, &record).is_err());
    for (field, concrete) in [
        ("behaviour", "t:e@1.0.0/other"),
        ("service", "t:e@1.0.0/other-worker"),
    ] {
        let raw = codec
            .encode(
                &ValueType::Primitive("string".into()),
                &Value::String(concrete.into()),
            )
            .unwrap();
        let raw = if field == "behaviour" {
            [vec![0x82, 1], raw].concat()
        } else {
            raw
        };
        assert!(codec.decode(&ty(world, field), &raw).is_err());
    }
}
