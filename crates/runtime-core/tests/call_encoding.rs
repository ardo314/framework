use framework_runtime_core::{EncodingLimits, Value, WorldStore};
use framework_schema::{SchemaSource, ValueType, compile_packages};
use std::collections::BTreeMap;

#[test]
fn transient_call_handles_round_trip_nested_schema_values_without_widening_stored_value_codec() {
    let packages = compile_packages(&[SchemaSource {
        name: "call.framework",
        text: "package test:call@1.0.0; interface types { type chunks = stream<list<u8>>; record input { data: option<chunks>, other: stream<stream<u64>>, target: entity-ref } }",
    }]).unwrap();
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    let foreign = store.create_world().unwrap();
    let foreign_entity = store.world_mut(foreign).unwrap().create_entity().unwrap();
    let world = store.world_mut(id).unwrap();
    world.install_packages(&packages).unwrap();
    let entity = world.create_entity().unwrap();
    let ty = ValueType::Named("test:call@1.0.0/types/input".into());
    let value = Value::named(
        "test:call@1.0.0/types/input",
        Value::Record(BTreeMap::from([
            (
                "data".into(),
                Value::Option(Some(Box::new(Value::named(
                    "test:call@1.0.0/types/chunks",
                    Value::U64(7),
                )))),
            ),
            ("other".into(), Value::U64(8)),
            ("target".into(), Value::EntityRef(entity)),
        ])),
    );
    let codec = world
        .call_value_codec(EncodingLimits::default())
        .unwrap()
        .with_stream_limit(2);
    let bytes = codec.encode(&ty, &value).unwrap();
    assert_eq!(bytes, vec![0x83, 0x81, 7, 8, 1]);
    let decoded = codec.decode(&ty, &bytes).unwrap();
    let inspected = codec.inspect(&ty, &bytes).unwrap();
    assert_eq!(
        inspected.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![7, 8]
    );
    assert_eq!(decoded.value, value);
    assert_eq!(
        decoded.streams.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![7, 8]
    );
    assert_eq!(
        decoded.streams[0].element,
        ValueType::List(Box::new(ValueType::Primitive("u8".into())))
    );
    assert_eq!(
        decoded.streams[1].element,
        ValueType::Stream(Box::new(ValueType::Primitive("u64".into())))
    );
    assert!(
        world
            .value_codec(EncodingLimits::default())
            .unwrap()
            .encode(&ty, &value)
            .is_err()
    );
    assert!(
        world
            .value_codec(EncodingLimits::default())
            .unwrap()
            .decode(&ty, &bytes)
            .is_err()
    );
    assert!(
        world
            .call_value_codec(EncodingLimits::default())
            .unwrap()
            .with_stream_limit(1)
            .decode(&ty, &bytes)
            .is_err()
    );
    assert!(
        codec
            .encode(
                &ValueType::Primitive("entity-ref".into()),
                &Value::EntityRef(foreign_entity)
            )
            .is_err()
    );
}

#[test]
fn call_handles_reject_zero_wrong_types_noncanonical_values_and_byte_or_handle_limits() {
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    let world = store.world(id).unwrap();
    let ty = ValueType::Stream(Box::new(ValueType::Primitive("u64".into())));
    let codec = world.call_value_codec(EncodingLimits::default()).unwrap();
    for invalid in [vec![0], vec![0xf5], vec![0x18, 1], vec![1, 0]] {
        assert!(codec.decode(&ty, &invalid).is_err());
        assert!(codec.inspect(&ty, &invalid).is_err());
    }
    assert!(codec.encode(&ty, &Value::U64(0)).is_err());
    assert!(codec.encode(&ty, &Value::U8(1)).is_err());
    assert!(
        world
            .call_value_codec(EncodingLimits {
                max_bytes: 0,
                ..Default::default()
            })
            .unwrap()
            .decode(&ty, &[1])
            .is_err()
    );
    assert!(
        world
            .call_value_codec(EncodingLimits::default())
            .unwrap()
            .with_stream_limit(0)
            .decode(&ty, &[1])
            .is_err()
    );
}

#[test]
fn inspecting_packed_call_bytes_preserves_schema_and_actual_encoded_length_validation() {
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    let world = store.world(id).unwrap();
    let ty = ValueType::Tuple(vec![
        ValueType::List(Box::new(ValueType::Primitive("u8".into()))),
        ValueType::Stream(Box::new(ValueType::Primitive("u64".into()))),
    ]);
    let value = Value::Tuple(vec![Value::Bytes(vec![0x5a; 1024 * 1024]), Value::U64(9)]);
    let codec = world.call_value_codec(EncodingLimits::default()).unwrap();
    let encoded = codec.encode(&ty, &value).unwrap();
    assert_eq!(codec.inspect(&ty, &encoded).unwrap()[0].id, 9);
    assert!(codec.inspect(&ty, &encoded[..encoded.len() - 1]).is_err());
    let mut trailing = encoded.clone();
    trailing.push(0);
    assert!(codec.inspect(&ty, &trailing).is_err());
    assert!(
        world
            .call_value_codec(EncodingLimits {
                max_bytes: encoded.len() - 1,
                ..Default::default()
            })
            .unwrap()
            .inspect(&ty, &encoded)
            .is_err()
    );
    let wrong = ValueType::Tuple(vec![
        ValueType::List(Box::new(ValueType::Primitive("u16".into()))),
        ValueType::Stream(Box::new(ValueType::Primitive("u64".into()))),
    ]);
    assert!(codec.inspect(&wrong, &encoded).is_err());
}
