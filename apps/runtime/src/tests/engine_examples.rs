//! Runtime engine examples retained as internal tests after removing the library target.

#[test]
fn world_store_1() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{Value, WorldStore};
    use framework_schema::{SchemaSource, compile_packages};
    use std::collections::BTreeMap;

    let schemas = compile_packages(&[SchemaSource {
        name: "counter.framework",
        text: "package demo:state@1.0.0; component counter { value: u64 }",
    }])?;
    let mut store = WorldStore::new()?;
    let world_id = store.create_world()?;
    let world = store.world_mut(world_id)?;
    world.install_packages(&schemas)?;
    let counter = world.component_type("demo:state@1.0.0/counter")?;
    let entity = world.create_entity()?;
    assert_eq!(world.components(entity)?.count(), 0);
    world.set_component(
        entity,
        &counter,
        Value::Record(BTreeMap::from([("value".into(), Value::U64(7))])),
    )?;
    assert_eq!(world.components(entity)?.count(), 1);
    assert!(world.remove_component(entity, &counter)?.is_some());
    Ok(())
}

#[test]
fn world_store_2() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{InstanceStatus, WorldStore};
    use framework_schema::{SchemaSource, compile_packages};

    let schemas = compile_packages(&[SchemaSource {
        name: "sensor.framework",
        text: "package demo:sensors@1.0.0; interface sensor; behaviour simulated implements sensor; service storage; system movement;",
    }])?;
    let mut store = WorldStore::new()?;
    let world_id = store.create_world()?;
    let world = store.world_mut(world_id)?;
    world.install_packages(&schemas)?;
    let entity = world.create_entity()?;
    let behaviour = world.attach_behaviour(entity, "demo:sensors@1.0.0/simulated")?;
    world.declare_service("demo:sensors@1.0.0/storage")?;
    world.declare_system("demo:sensors@1.0.0/movement")?;
    assert_eq!(
        world.behaviour_status(&behaviour)?,
        InstanceStatus::Unavailable
    );
    let concrete = world.executable_type(behaviour.concrete_type())?;
    let connection = world.connect_execution()?;
    world.register_implementation(connection, &concrete)?;
    assert_eq!(
        world.behaviour_status(&behaviour)?,
        InstanceStatus::Available
    );
    world.disconnect_execution(connection)?;
    assert_eq!(world.behaviours(entity)?.count(), 1);
    assert_eq!(
        world.behaviour_status(&behaviour)?,
        InstanceStatus::Unavailable
    );
    Ok(())
}

#[test]
fn world_store_3() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{Error, WorldStore};
    use framework_schema::{SchemaSource, compile_packages};

    let schemas = compile_packages(&[SchemaSource {
        name: "graph.framework",
        text: "package demo:graph@1.0.0; relationship part-of;",
    }])?;
    let mut store = WorldStore::new()?;
    let world_id = store.create_world()?;
    let world = store.world_mut(world_id)?;
    world.install_packages(&schemas)?;
    let wheel = world.create_entity()?;
    let car = world.create_entity()?;
    let part_of = world.relationship_type("demo:graph@1.0.0/part-of")?;
    assert!(world.add_relationship(wheel, &part_of, car)?);
    assert!(!world.add_relationship(wheel, &part_of, car)?);
    assert_eq!(
        world
            .relationship_targets(wheel, &part_of)?
            .collect::<Vec<_>>(),
        [car]
    );
    world.delete_entity(car)?;
    assert_eq!(world.relationship_targets(wheel, &part_of)?.count(), 0);
    assert!(matches!(
        world.resolve_entity(car),
        Err(Error::EntityNotFound { .. })
    ));
    Ok(())
}

#[test]
fn queries_1() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{EntityFilter, Presence, Query, Value, WorldStore};
    use framework_schema::{SchemaSource, compile_packages};
    use std::collections::BTreeMap;

    let schemas = compile_packages(&[SchemaSource {
        name: "query.framework",
        text: "package demo:query@1.0.0; component counter { value: u64 }",
    }])?;
    let mut store = WorldStore::new()?;
    let id = store.create_world()?;
    let world = store.world_mut(id)?;
    world.install_packages(&schemas)?;
    let entity = world.create_entity()?;
    let counter = world.component_type("demo:query@1.0.0/counter")?;
    world.set_component(
        entity,
        &counter,
        Value::Record(BTreeMap::from([("value".into(), Value::U64(7))])),
    )?;
    let query = Query {
        filter: EntityFilter {
            all: vec![Presence::Component(counter.clone())],
            ..Default::default()
        },
        project: vec![counter],
        ..Default::default()
    };
    let result = world.query(&query)?;
    assert_eq!(result.rows()[0].entity, entity);
    assert!(result.rows()[0].components[0].is_some());
    Ok(())
}

#[test]
fn queries_2() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        EntityFilter, Query, QueryDirection, RelationshipMatch, RelationshipStep, WorldStore,
    };
    use framework_schema::{SchemaSource, compile_packages};

    let schemas = compile_packages(&[SchemaSource {
        name: "path.framework",
        text: "package demo:path@1.0.0; relationship part-of;",
    }])?;
    let mut store = WorldStore::new()?;
    let id = store.create_world()?;
    let world = store.world_mut(id)?;
    world.install_packages(&schemas)?;
    let wheel = world.create_entity()?;
    let car = world.create_entity()?;
    let kind = world.relationship_type("demo:path@1.0.0/part-of")?;
    world.add_relationship(wheel, &kind, car)?;
    let query = Query {
        related: vec![RelationshipMatch {
            path: vec![RelationshipStep {
                relationship: kind,
                direction: QueryDirection::Outgoing,
            }],
            target: EntityFilter {
                entities: Some(vec![car]),
                ..Default::default()
            },
        }],
        ..Default::default()
    };
    let result = world.query(&query)?;
    let page = result.page(0, 10)?;
    assert_eq!(page.rows()[0].entity, wheel);
    assert_eq!(page.next_offset(), None);
    Ok(())
}

#[test]
fn value_encoding_1() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{EncodingLimits, Value, WorldStore};
    use framework_schema::{SchemaSource, compile_packages};
    use std::collections::BTreeMap;

    let schemas = compile_packages(&[SchemaSource {
        name: "position.framework",
        text: "package demo:encoding@1.0.0; component position { z: u16, a: string }",
    }])?;
    let mut store = WorldStore::new()?;
    let id = store.create_world()?;
    let world = store.world_mut(id)?;
    world.install_packages(&schemas)?;
    let component = world.component_type("demo:encoding@1.0.0/position")?;
    let value = Value::Record(BTreeMap::from([
        ("a".into(), Value::String("ok".into())),
        ("z".into(), Value::U16(7)),
    ]));
    let codec = world.value_codec(EncodingLimits::default())?;
    let encoded = codec.encode_component(&component, &value)?;
    assert_eq!(encoded, [0x82, 0x07, 0x62, 0x6f, 0x6b]);
    assert_eq!(codec.decode_component(&component, &encoded)?, value);
    // Decoding validates and returns a value; it does not publish a component.
    Ok(())
}

#[test]
fn lifecycle_1() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{ExecutionDirective, PluginLifecycleStatus, WorldState, WorldStore};
    use framework_schema::{SchemaSource, compile_packages};

    let schemas = compile_packages(&[SchemaSource {
        name: "worker.framework",
        text: "package demo:lifecycle@1.0.0; service worker;",
    }])?;
    let mut store = WorldStore::new()?;
    let id = store.create_world()?;
    let world = store.world_mut(id)?;
    world.install_packages(&schemas)?;
    let service = world.declare_service("demo:lifecycle@1.0.0/worker")?;
    let executable = world.executable_type(service.concrete_type())?;
    let connection = world.connect_execution()?;
    world.register_implementation(connection, &executable)?;
    assert_eq!(world.state(), WorldState::Inactive);
    let start = world.start()?;
    assert_eq!(world.state(), WorldState::Running); // No readiness barrier.
    world.report_lifecycle(connection, start, PluginLifecycleStatus::Ready)?;
    let permit = world.admit_service(&service)?;
    // Release world access before running application work in a host adapter.
    world.pause()?;
    assert_eq!(
        world.execution_directive(&permit)?,
        ExecutionDirective::Continue
    );
    world.stop()?;
    assert_eq!(
        world.execution_directive(&permit)?,
        ExecutionDirective::CancelRequested
    );
    Ok(())
}

#[test]
fn mutations_1() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{Error, Value, WorldStore};
    use framework_schema::{SchemaSource, compile_packages};
    use std::collections::BTreeMap;

    let schemas = compile_packages(&[SchemaSource {
        name: "counter.framework",
        text: "package demo:state@1.0.0; component counter { value: u64 }",
    }])?;
    let mut store = WorldStore::new()?;
    let id = store.create_world()?;
    let world = store.world_mut(id)?;
    world.install_packages(&schemas)?;
    let entity = world.create_entity()?;
    let counter = world.component_type("demo:state@1.0.0/counter")?;
    let value = |n| Value::Record(BTreeMap::from([("value".into(), Value::U64(n))]));
    let absent = world.component_with_revision(entity, &counter)?.revision;
    world.compare_set_component(entity, &counter, &absent, value(1))?;
    let observed = world.component_with_revision(entity, &counter)?.revision;
    world.set_component(entity, &counter, value(2))?;
    assert!(matches!(
        world.compare_set_component(entity, &counter, &observed, value(3)),
        Err(Error::ComponentRevisionConflict)
    ));
    assert_eq!(world.component(entity, &counter)?, Some(&value(2)));
    Ok(())
}
