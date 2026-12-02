use framework_runtime_core::{
    Error, Value, ValueError, ValueErrorKind as Kind, WorldId, WorldLimits, WorldStore,
};
use framework_schema::{CompiledPackages, DeclarationKind, SchemaSource, compile_packages};
use std::collections::{BTreeMap, BTreeSet};

const SCHEMA: &str = include_str!("../../../conformance/schemas/world/store.framework");
const PREFIX: &str = "test:world@1.0.0";

fn compile(sources: &[&str]) -> CompiledPackages {
    compile_packages(
        &sources
            .iter()
            .map(|text| SchemaSource {
                name: "world.fixture",
                text,
            })
            .collect::<Vec<_>>(),
    )
    .unwrap()
}
fn record<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Record(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}
fn xy(x: f64, y: f64) -> Value {
    record([("x", Value::F64(x)), ("y", Value::F64(y))])
}
fn named(name: &str, value: Value) -> Value {
    Value::named(format!("{PREFIX}/values/{name}"), value)
}
fn setup() -> (WorldStore, WorldId) {
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    store
        .world_mut(id)
        .unwrap()
        .install_packages(&compile(&[SCHEMA]))
        .unwrap();
    (store, id)
}
fn invalid(error: Error) -> ValueError {
    let Error::InvalidValue { error, .. } = error else {
        panic!("expected value validation failure: {error}")
    };
    error
}

#[test]
fn worlds_and_stores_are_isolated_even_when_local_ids_coincide() {
    let (mut store, a) = setup();
    let b = store.create_world().unwrap();
    let entity_a = store.world_mut(a).unwrap().create_entity().unwrap();
    let entity_b = store.world_mut(b).unwrap().create_entity().unwrap();
    assert_eq!(entity_a.id(), entity_b.id());
    assert_ne!(entity_a, entity_b);
    assert!(store.world(b).unwrap().package(PREFIX).is_none());
    assert!(matches!(
        store
            .world(b)
            .unwrap()
            .component_type(&format!("{PREFIX}/position")),
        Err(Error::TypeNotFound(_))
    ));
    let component_a = store
        .world(a)
        .unwrap()
        .component_type(&format!("{PREFIX}/position"))
        .unwrap();
    store
        .world_mut(a)
        .unwrap()
        .set_component(entity_a, &component_a, xy(1.0, 2.0))
        .unwrap();
    store
        .world_mut(b)
        .unwrap()
        .install_packages(&compile(&[SCHEMA]))
        .unwrap();
    let component_b = store
        .world(b)
        .unwrap()
        .component_type(component_a.id())
        .unwrap();
    let world_b = store.world_mut(b).unwrap();
    assert!(matches!(
        world_b.set_component(entity_a, &component_b, xy(3.0, 4.0)),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.set_component(entity_b, &component_a, xy(3.0, 4.0)),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.component(entity_a, &component_b),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.remove_component(entity_b, &component_a),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.components(entity_a),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(world_b.component(entity_b, &component_b).unwrap().is_none());
    assert_eq!(
        store
            .world(a)
            .unwrap()
            .component(entity_a, &component_a)
            .unwrap(),
        Some(&xy(1.0, 2.0))
    );
    let (mut other, other_id) = setup();
    let other_entity = other.world_mut(other_id).unwrap().create_entity().unwrap();
    assert_ne!(a, other_id);
    assert!(matches!(
        store.world(other_id),
        Err(Error::WorldNotFound(_))
    ));
    assert!(matches!(
        store.world(a).unwrap().components(other_entity),
        Err(Error::WorldMismatch { .. })
    ));
}

#[test]
fn entities_have_only_identity_and_components_replace_whole_values() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    assert_eq!(
        world.entities().count(),
        0,
        "installation must not create world instances"
    );
    let entity = world.create_entity().unwrap();
    assert_eq!(world.entity(entity.id()).unwrap(), entity);
    assert_eq!(world.components(entity).unwrap().count(), 0);
    let position = world.component_type(&format!("{PREFIX}/position")).unwrap();
    let name = world.component_type(&format!("{PREFIX}/name")).unwrap();
    assert!(
        world
            .set_component(entity, &position, xy(1.0, 2.0))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        world
            .set_component(entity, &position, xy(3.0, 4.0))
            .unwrap(),
        Some(xy(1.0, 2.0))
    );
    world
        .set_component(
            entity,
            &name,
            record([("value", Value::String("robot".into()))]),
        )
        .unwrap();
    assert_eq!(world.components(entity).unwrap().count(), 2);
    assert_eq!(
        world.component(entity, &position).unwrap(),
        Some(&xy(3.0, 4.0))
    );
    assert_eq!(
        world.remove_component(entity, &position).unwrap(),
        Some(xy(3.0, 4.0))
    );
    assert!(world.remove_component(entity, &position).unwrap().is_none());
    assert_eq!(world.components(entity).unwrap().count(), 1);
    assert_eq!(world.entities().collect::<Vec<_>>(), [entity]);
}

#[test]
fn invalid_writes_never_change_existing_or_absent_components() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let position = world.component_type(&format!("{PREFIX}/position")).unwrap();
    for candidate in [
        Value::Bool(true),
        record([("x", Value::F64(1.0))]),
        record([
            ("x", Value::F64(1.0)),
            ("y", Value::F64(2.0)),
            ("extra", Value::Bool(true)),
        ]),
        record([("x", Value::U64(1)), ("y", Value::F64(2.0))]),
    ] {
        invalid(
            world
                .set_component(entity, &position, candidate.clone())
                .unwrap_err(),
        );
        assert!(world.component(entity, &position).unwrap().is_none());
        world
            .set_component(entity, &position, xy(7.0, 8.0))
            .unwrap();
        invalid(
            world
                .set_component(entity, &position, candidate)
                .unwrap_err(),
        );
        assert_eq!(
            world.component(entity, &position).unwrap(),
            Some(&xy(7.0, 8.0))
        );
        world.remove_component(entity, &position).unwrap();
    }
    let error = invalid(
        world
            .set_component(
                entity,
                &position,
                record([("x", Value::String("bad".into())), ("y", Value::F64(2.0))]),
            )
            .unwrap_err(),
    );
    assert_eq!(error.path, "$[\"x\"]");
    assert!(matches!(error.kind, Kind::TypeMismatch { .. }));
}

#[test]
fn schema_installation_is_idempotent_and_rejects_entire_conflicting_bundles() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let position = world.component_type(&format!("{PREFIX}/position")).unwrap();
    world
        .set_component(entity, &position, xy(1.0, 2.0))
        .unwrap();
    let count = world.declarations().count();
    world.install_packages(&compile(&[SCHEMA])).unwrap();
    assert_eq!(world.packages().count(), 1);
    assert_eq!(world.declarations().count(), count);
    let changed = SCHEMA.replace("component position { x: f64", "component position { x: f32");
    let candidate = compile(&["package aaa:new@1.0.0; component data { v: u8 }", &changed]);
    assert!(matches!(
        world.install_packages(&candidate),
        Err(Error::SchemaConflict { .. })
    ));
    assert!(world.package("aaa:new@1.0.0").is_none());
    assert!(world.component_type("aaa:new@1.0.0/data").is_err());
    assert_eq!(world.declarations().count(), count);
    assert_eq!(
        world.component(entity, &position).unwrap(),
        Some(&xy(1.0, 2.0))
    );
    assert_eq!(
        world
            .declaration(&format!("{PREFIX}/simulated"))
            .unwrap()
            .kind,
        DeclarationKind::Behaviour
    );
    assert!(matches!(
        world.component_type(&format!("{PREFIX}/sensor")),
        Err(Error::WrongTypeKind { .. })
    ));
    assert!(matches!(
        world.service_reference(&format!("{PREFIX}/simulated")),
        Err(Error::WrongTypeKind { .. })
    ));
}

#[test]
fn exact_versioned_types_coexist_on_one_entity_without_coercion() {
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    let world = store.world_mut(id).unwrap();
    world
        .install_packages(&compile(&[
            "package test:data@1.0.0; component count { value: u32 }",
            "package test:data@2.0.0; component count { value: u64 }",
        ]))
        .unwrap();
    let entity = world.create_entity().unwrap();
    let old = world.component_type("test:data@1.0.0/count").unwrap();
    let new = world.component_type("test:data@2.0.0/count").unwrap();
    world
        .set_component(entity, &old, record([("value", Value::U32(4))]))
        .unwrap();
    world
        .set_component(entity, &new, record([("value", Value::U64(4))]))
        .unwrap();
    assert_eq!(world.components(entity).unwrap().count(), 2);
    assert!(matches!(
        invalid(
            world
                .set_component(entity, &old, record([("value", Value::U64(4))]))
                .unwrap_err()
        )
        .kind,
        Kind::TypeMismatch { .. }
    ));
}

fn snapshot() -> Value {
    record([
        ("location", named("point", xy(1.0, 2.0))),
        ("count", named("count", Value::U64(7))),
        ("status", named("status", Value::Enum("active".into()))),
        (
            "permissions",
            named("permissions", Value::Flags(BTreeSet::from(["read".into()]))),
        ),
        (
            "payload",
            named(
                "payload",
                Value::Variant {
                    case: "point".into(),
                    payload: Some(Box::new(named("point", xy(3.0, 4.0)))),
                },
            ),
        ),
    ])
}

#[test]
fn named_records_aliases_enums_flags_and_variants_validate_nominally() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let component = world.component_type(&format!("{PREFIX}/snapshot")).unwrap();
    world.set_component(entity, &component, snapshot()).unwrap();
    for (field, value, reason) in [
        (
            "location",
            Value::named("another:package@1.0.0/point", xy(1.0, 2.0)),
            "nominal",
        ),
        ("count", Value::U64(7), "named"),
        ("count", named("count", Value::U32(7)), "u64"),
        (
            "status",
            named("status", Value::Enum("unknown".into())),
            "unknown case",
        ),
        (
            "permissions",
            named(
                "permissions",
                Value::Flags(BTreeSet::from(["execute".into()])),
            ),
            "unknown case",
        ),
        (
            "payload",
            named(
                "payload",
                Value::Variant {
                    case: "empty".into(),
                    payload: Some(Box::new(Value::Bool(true))),
                },
            ),
            "payload presence",
        ),
        (
            "payload",
            named(
                "payload",
                Value::Variant {
                    case: "point".into(),
                    payload: None,
                },
            ),
            "payload presence",
        ),
        (
            "payload",
            named(
                "payload",
                Value::Variant {
                    case: "unknown".into(),
                    payload: None,
                },
            ),
            "unknown case",
        ),
    ] {
        let Value::Record(mut candidate) = snapshot() else {
            unreachable!()
        };
        candidate.insert(field.into(), value);
        let error = invalid(
            world
                .set_component(entity, &component, Value::Record(candidate))
                .unwrap_err(),
        );
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(
            world.component(entity, &component).unwrap(),
            Some(&snapshot())
        );
    }
}

fn containers() -> Value {
    record([
        ("bytes", Value::Bytes(vec![0, 255])),
        (
            "values",
            Value::List(vec![Value::U16(1), Value::U16(65535)]),
        ),
        (
            "pair",
            Value::Tuple(vec![Value::U8(4), Value::String("pair".into())]),
        ),
        (
            "optional",
            Value::Option(Some(Box::new(Value::String("present".into())))),
        ),
        ("result", Value::Result(Ok(Some(Box::new(Value::U32(4)))))),
        ("unit-ok", Value::Result(Ok(None))),
        ("unit-error", Value::Result(Err(None))),
        ("unit", Value::Result(Ok(None))),
    ])
}

#[test]
fn container_shapes_arm_payloads_and_element_widths_are_checked() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let component = world
        .component_type(&format!("{PREFIX}/containers"))
        .unwrap();
    world
        .set_component(entity, &component, containers())
        .unwrap();
    for (field, value) in [
        ("values", Value::List(vec![Value::U16(1), Value::U32(2)])),
        ("values", Value::Bytes(vec![1, 2])),
        ("pair", Value::Tuple(vec![Value::U8(2)])),
        ("optional", Value::Option(Some(Box::new(Value::U32(3))))),
        ("result", Value::Result(Ok(None))),
        ("result", Value::Result(Err(Some(Box::new(Value::U32(2)))))),
        (
            "unit",
            Value::Result(Ok(Some(Box::new(Value::Tuple(vec![]))))),
        ),
    ] {
        let Value::Record(mut candidate) = containers() else {
            unreachable!()
        };
        candidate.insert(field.into(), value);
        invalid(
            world
                .set_component(entity, &component, Value::Record(candidate))
                .unwrap_err(),
        );
        assert_eq!(
            world.component(entity, &component).unwrap(),
            Some(&containers())
        );
    }
    let mut alternate = if let Value::Record(fields) = containers() {
        fields
    } else {
        unreachable!()
    };
    alternate.insert("optional".into(), Value::Option(None));
    alternate.insert(
        "bytes".into(),
        Value::List(vec![Value::U8(1), Value::U8(2)]),
    );
    alternate.insert(
        "result".into(),
        Value::Result(Err(Some(Box::new(Value::String("domain".into()))))),
    );
    alternate.insert("unit".into(), Value::Result(Err(None)));
    world
        .set_component(entity, &component, Value::Record(alternate))
        .unwrap();
}

#[test]
fn reference_values_preserve_concrete_targets_and_reject_nested_cross_world_use() {
    let (mut store, a) = setup();
    let b = store.create_world().unwrap();
    store
        .world_mut(b)
        .unwrap()
        .install_packages(&compile(&[SCHEMA]))
        .unwrap();
    let a_entity = store.world_mut(a).unwrap().create_entity().unwrap();
    let b_entity = store.world_mut(b).unwrap().create_entity().unwrap();
    let refs = |world: &framework_runtime_core::World, entity| {
        record([
            ("entity", Value::EntityRef(entity)),
            (
                "behaviour",
                Value::BehaviourRef(
                    world
                        .behaviour_reference(entity, &format!("{PREFIX}/simulated"))
                        .unwrap(),
                ),
            ),
            (
                "service",
                Value::ServiceRef(
                    world
                        .service_reference(&format!("{PREFIX}/storage"))
                        .unwrap(),
                ),
            ),
            ("blob", Value::Blob(world.blob_reference(vec![1, 2, 3]))),
            (
                "history",
                named(
                    "history",
                    record([(
                        "entities",
                        Value::List(vec![Value::Option(Some(Box::new(Value::EntityRef(
                            entity,
                        ))))]),
                    )]),
                ),
            ),
        ])
    };
    let local = refs(store.world(a).unwrap(), a_entity);
    let Value::Record(foreign) = refs(store.world(b).unwrap(), b_entity) else {
        unreachable!()
    };
    let world = store.world_mut(a).unwrap();
    let component = world
        .component_type(&format!("{PREFIX}/references"))
        .unwrap();
    world
        .set_component(a_entity, &component, local.clone())
        .unwrap();
    for (name, value) in foreign {
        let Value::Record(mut fields) = local.clone() else {
            unreachable!()
        };
        fields.insert(name, value);
        let error = invalid(
            world
                .set_component(a_entity, &component, Value::Record(fields))
                .unwrap_err(),
        );
        assert!(
            matches!(error.kind, Kind::CrossWorldReference { .. }),
            "{error}"
        );
        assert_eq!(world.component(a_entity, &component).unwrap(), Some(&local));
    }
    for (name, value) in [
        (
            "behaviour",
            Value::BehaviourRef(
                world
                    .behaviour_reference(a_entity, &format!("{PREFIX}/unrelated"))
                    .unwrap(),
            ),
        ),
        (
            "service",
            Value::ServiceRef(
                world
                    .service_reference(&format!("{PREFIX}/other-storage"))
                    .unwrap(),
            ),
        ),
    ] {
        let Value::Record(mut fields) = local.clone() else {
            unreachable!()
        };
        fields.insert(name.into(), value);
        assert!(matches!(
            invalid(
                world
                    .set_component(a_entity, &component, Value::Record(fields))
                    .unwrap_err()
            )
            .kind,
            Kind::ReferenceContract { .. }
        ));
    }
}

#[test]
fn numeric_widths_and_non_finite_floats_are_preserved_without_coercion() {
    let cases = [
        ("bool", Value::Bool(true)),
        ("u8", Value::U8(u8::MAX)),
        ("u16", Value::U16(u16::MAX)),
        ("u32", Value::U32(u32::MAX)),
        ("u64", Value::U64(u64::MAX)),
        ("s8", Value::S8(i8::MIN)),
        ("s16", Value::S16(i16::MIN)),
        ("s32", Value::S32(i32::MIN)),
        ("s64", Value::S64(i64::MIN)),
        ("f32", Value::F32(f32::INFINITY)),
        ("f64", Value::F64(f64::NAN)),
        ("char", Value::Char('🚀')),
        ("string", Value::String("text".into())),
    ];
    let declarations = cases
        .iter()
        .enumerate()
        .map(|(i, (kind, _))| format!("component c{i} {{ v: {kind} }}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    let world = store.world_mut(id).unwrap();
    world
        .install_packages(&compile(&[&format!(
            "package test:scalars@1.0.0; {declarations}"
        )]))
        .unwrap();
    let entity = world.create_entity().unwrap();
    for (i, (_, value)) in cases.into_iter().enumerate() {
        let component = world
            .component_type(&format!("test:scalars@1.0.0/c{i}"))
            .unwrap();
        let expected = value.clone();
        world
            .set_component(entity, &component, record([("v", value)]))
            .unwrap();
        invalid(
            world
                .set_component(entity, &component, record([("v", Value::Tuple(vec![]))]))
                .unwrap_err(),
        );
        let Some(Value::Record(fields)) = world.component(entity, &component).unwrap() else {
            panic!("record")
        };
        match (&expected, &fields["v"]) {
            (Value::F64(expected), Value::F64(actual)) => {
                assert_eq!(expected.to_bits(), actual.to_bits())
            }
            _ => assert_eq!(&fields["v"], &expected),
        }
    }
}

#[test]
fn large_byte_values_move_into_state_without_per_byte_dynamic_values_or_read_copies() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let component = world
        .component_type(&format!("{PREFIX}/containers"))
        .unwrap();
    let bytes = vec![0xA5; 1_000_000];
    let pointer = bytes.as_ptr();
    let Value::Record(mut candidate) = containers() else {
        unreachable!()
    };
    candidate.insert("bytes".into(), Value::Bytes(bytes));
    world
        .set_component(entity, &component, Value::Record(candidate))
        .unwrap();
    let Some(Value::Record(fields)) = world.component(entity, &component).unwrap() else {
        panic!("record")
    };
    let Value::Bytes(stored) = &fields["bytes"] else {
        panic!("bytes")
    };
    assert_eq!(stored.len(), 1_000_000);
    assert_eq!(stored.as_ptr(), pointer);
    assert_eq!(stored[999_999], 0xA5);
}

#[test]
fn configurable_depth_guard_rejects_replacements_without_partial_state_changes() {
    let mut store = WorldStore::with_limits(WorldLimits { max_value_depth: 2 }).unwrap();
    let id = store.create_world().unwrap();
    let world = store.world_mut(id).unwrap();
    world.install_packages(&compile(&[SCHEMA])).unwrap();
    let entity = world.create_entity().unwrap();
    let component = world.component_type(&format!("{PREFIX}/nested")).unwrap();
    let empty = record([("values", Value::List(vec![]))]);
    world
        .set_component(entity, &component, empty.clone())
        .unwrap();
    let tuple = Value::Tuple(vec![Value::U8(1), Value::String("x".into())]);
    let nested = record([(
        "values",
        Value::List(vec![Value::Option(Some(Box::new(tuple)))]),
    )]);
    let error = invalid(world.set_component(entity, &component, nested).unwrap_err());
    assert_eq!(error.kind, Kind::DepthLimit { limit: 2 });
    assert_eq!(world.component(entity, &component).unwrap(), Some(&empty));
}

#[test]
fn empty_components_and_missing_entities_have_distinct_outcomes() {
    let mut store = WorldStore::new().unwrap();
    let a = store.create_world().unwrap();
    let b = store.create_world().unwrap();
    let world_b = store.world_mut(b).unwrap();
    world_b.create_entity().unwrap();
    let missing = world_b.create_entity().unwrap().id();
    let world = store.world_mut(a).unwrap();
    assert!(matches!(
        world.entity(missing),
        Err(Error::EntityNotFound { .. })
    ));
    world
        .install_packages(&compile(&["package test:empty@1.0.0; component empty;"]))
        .unwrap();
    let entity = world.create_entity().unwrap();
    let component = world.component_type("test:empty@1.0.0/empty").unwrap();
    world
        .set_component(entity, &component, Value::Record(BTreeMap::new()))
        .unwrap();
    assert_eq!(world.components(entity).unwrap().count(), 1);
}

#[test]
fn cross_package_nominal_values_and_dependency_fingerprints_are_enforced() {
    let types = "package test:types@1.0.0; interface values { record value { count: u64 } }";
    let data = "package test:data@1.0.0; component data { use test:types/values@1.0.0.{value}; item: value }";
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    let world = store.world_mut(id).unwrap();
    world.install_packages(&compile(&[types, data])).unwrap();
    let entity = world.create_entity().unwrap();
    let component = world.component_type("test:data@1.0.0/data").unwrap();
    let value = record([(
        "item",
        Value::named(
            "test:types@1.0.0/values/value",
            record([("count", Value::U64(9))]),
        ),
    )]);
    world
        .set_component(entity, &component, value.clone())
        .unwrap();
    let changed = types.replace("u64", "u32");
    assert!(matches!(
        world.install_packages(&compile(&[&changed, data])),
        Err(Error::SchemaConflict { .. })
    ));
    assert_eq!(world.component(entity, &component).unwrap(), Some(&value));
    assert_eq!(
        world
            .package("test:data@1.0.0")
            .unwrap()
            .schema()
            .dependencies
            .len(),
        1
    );
}

#[test]
fn long_named_alias_values_validate_iteratively_with_an_explicit_resource_limit() {
    let mut declarations = Vec::new();
    for i in 0..400 {
        declarations.push(format!("type t{i} = t{};", i + 1));
    }
    declarations.push("type t400 = u8;".into());
    let source = format!(
        "package test:deep@1.0.0; interface values {{ {} }} component data {{ use values.{{t0}}; value: t0 }}",
        declarations.join("\n")
    );
    let mut value = Value::U8(7);
    for i in (0..=400).rev() {
        value = Value::named(format!("test:deep@1.0.0/values/t{i}"), value);
    }
    let mut store = WorldStore::with_limits(WorldLimits {
        max_value_depth: 512,
    })
    .unwrap();
    let id = store.create_world().unwrap();
    let world = store.world_mut(id).unwrap();
    world.install_packages(&compile(&[&source])).unwrap();
    let entity = world.create_entity().unwrap();
    let component = world.component_type("test:deep@1.0.0/data").unwrap();
    world
        .set_component(entity, &component, record([("value", value)]))
        .unwrap();
    assert!(world.component(entity, &component).unwrap().is_some());
}

#[test]
fn concurrently_created_stores_never_alias_world_handles() {
    let threads: Vec<_> = (0..16)
        .map(|_| {
            std::thread::spawn(|| {
                let mut store = WorldStore::new().unwrap();
                store.create_world().unwrap()
            })
        })
        .collect();
    let ids: BTreeSet<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert_eq!(ids.len(), 16);
}
