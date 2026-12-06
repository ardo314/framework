use framework_runtime_core::{
    ComponentMutation, Error, Presence, Query, Value, WorldId, WorldStore,
};
use framework_schema::{SchemaSource, compile_packages};
use std::{
    collections::BTreeMap,
    sync::{Barrier, RwLock, mpsc},
    thread,
};

const PREFIX: &str = "test:consistency@1.0.0";

fn setup() -> (WorldStore, WorldId) {
    let schemas = compile_packages(&[SchemaSource {
        name: "consistency.framework",
        text: "package test:consistency@1.0.0; component counter { value: u64 } behaviour worker; relationship link;",
    }])
    .unwrap();
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    store
        .world_mut(id)
        .unwrap()
        .install_packages(&schemas)
        .unwrap();
    (store, id)
}

fn value(number: u64) -> Value {
    Value::Record(BTreeMap::from([("value".into(), Value::U64(number))]))
}

#[test]
fn borrowed_query_and_pages_remain_consistent_while_writer_waits() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let component = world.component_type(&format!("{PREFIX}/counter")).unwrap();
    let entity = world.create_entity().unwrap();
    let other = world.create_entity().unwrap();
    world.set_component(entity, &component, value(1)).unwrap();
    world.set_component(other, &component, value(1)).unwrap();
    let store = RwLock::new(store);
    let (attempted, attempt) = mpsc::channel();
    thread::scope(|scope| {
        let read = store.read().unwrap();
        let query = Query {
            project: vec![component.clone()],
            ..Default::default()
        };
        let result = read.world(id).unwrap().query(&query).unwrap();
        let writer = scope.spawn(|| {
            assert!(store.try_write().is_err());
            attempted.send(()).unwrap();
            store
                .write()
                .unwrap()
                .world_mut(id)
                .unwrap()
                .apply_component_batch(
                    vec![entity, other]
                        .into_iter()
                        .map(|entity| ComponentMutation::Set {
                            entity,
                            component: component.clone(),
                            value: value(2),
                            expected: None,
                        })
                        .collect(),
                )
                .unwrap();
        });
        attempt.recv().unwrap();
        assert_eq!(result.rows()[0].components, [Some(&value(1))]);
        assert_eq!(result.rows()[1].components, [Some(&value(1))]);
        assert_eq!(
            result.page(0, 1).unwrap().rows()[0].components,
            [Some(&value(1))]
        );
        drop(result);
        drop(read);
        writer.join().unwrap();
        let read = store.read().unwrap();
        let result = read.world(id).unwrap().query(&query).unwrap();
        assert_eq!(result.rows()[0].components, [Some(&value(2))]);
        assert_eq!(result.rows()[1].components, [Some(&value(2))]);
    });
}

#[test]
fn competing_read_modify_write_operations_reject_one_stale_update() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let component = world.component_type(&format!("{PREFIX}/counter")).unwrap();
    world.set_component(entity, &component, value(0)).unwrap();
    let store = RwLock::new(store);
    let barrier = Barrier::new(2);
    thread::scope(|scope| {
        let update = || {
            let revision = {
                let read = store.read().unwrap();
                let observation = read
                    .world(id)
                    .unwrap()
                    .component_with_revision(entity, &component)
                    .unwrap();
                assert_eq!(observation.value, Some(&value(0)));
                observation.revision
            };
            barrier.wait();
            store
                .write()
                .unwrap()
                .world_mut(id)
                .unwrap()
                .compare_set_component(entity, &component, &revision, value(1))
        };
        let a = scope.spawn(update);
        let b = scope.spawn(update);
        let results = [a.join().unwrap(), b.join().unwrap()];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|result| matches!(result, Err(Error::ComponentRevisionConflict)))
                .count(),
            1
        );
    });
    assert_eq!(
        store
            .read()
            .unwrap()
            .world(id)
            .unwrap()
            .component(entity, &component)
            .unwrap(),
        Some(&value(1))
    );
}

#[test]
fn revisions_detect_same_value_writes_removal_and_reattachment() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let component = world.component_type(&format!("{PREFIX}/counter")).unwrap();
    let absent = world
        .component_with_revision(entity, &component)
        .unwrap()
        .revision;
    assert_eq!(
        world
            .compare_remove_component(entity, &component, &absent)
            .unwrap(),
        None
    );
    world
        .compare_set_component(entity, &component, &absent, value(1))
        .unwrap();
    let first = world
        .component_with_revision(entity, &component)
        .unwrap()
        .revision;
    world.set_component(entity, &component, value(1)).unwrap();
    assert!(matches!(
        world.compare_remove_component(entity, &component, &first),
        Err(Error::ComponentRevisionConflict)
    ));
    let second = world
        .component_with_revision(entity, &component)
        .unwrap()
        .revision;
    assert_eq!(
        world
            .compare_remove_component(entity, &component, &second)
            .unwrap(),
        Some(value(1))
    );
    assert!(matches!(
        world.compare_set_component(entity, &component, &absent, value(2)),
        Err(Error::ComponentRevisionConflict)
    ));
    world.set_component(entity, &component, value(1)).unwrap();
    assert!(matches!(
        world.compare_set_component(entity, &component, &second, value(2)),
        Err(Error::ComponentRevisionConflict)
    ));
    assert_eq!(
        world.component(entity, &component).unwrap(),
        Some(&value(1))
    );
}

#[test]
fn present_tokens_ignore_unrelated_changes_and_absence_tokens_are_conservative() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    world
        .install_packages(
            &compile_packages(&[SchemaSource {
                name: "other.framework",
                text: "package test:other@1.0.0; component counter { value: u64 }",
            }])
            .unwrap(),
        )
        .unwrap();
    let a = world.create_entity().unwrap();
    let b = world.create_entity().unwrap();
    let component = world.component_type(&format!("{PREFIX}/counter")).unwrap();
    let other = world.component_type("test:other@1.0.0/counter").unwrap();
    let absent = world
        .component_with_revision(a, &component)
        .unwrap()
        .revision;
    world.set_component(b, &component, value(1)).unwrap();
    world
        .compare_set_component(a, &component, &absent, value(2))
        .unwrap();
    let present = world
        .component_with_revision(a, &component)
        .unwrap()
        .revision;
    let absent_other = world.component_with_revision(a, &other).unwrap().revision;
    assert!(matches!(
        world.compare_set_component(a, &other, &present, value(3)),
        Err(Error::ComponentRevisionConflict)
    ));
    world.set_component(a, &other, value(3)).unwrap();
    world.remove_component(a, &other).unwrap();
    world
        .compare_set_component(a, &component, &present, value(4))
        .unwrap();
    assert!(matches!(
        world.compare_set_component(a, &other, &absent_other, value(5)),
        Err(Error::ComponentRevisionConflict)
    ));
    assert_eq!(world.component(a, &other).unwrap(), None);
}

#[test]
fn revisions_are_scoped_and_invalid_writes_preserve_values_and_tokens() {
    let (mut store, id) = setup();
    let (mut foreign_store, foreign_id) = setup();
    let foreign = foreign_store.world_mut(foreign_id).unwrap();
    let foreign_entity = foreign.create_entity().unwrap();
    let foreign_type = foreign
        .component_type(&format!("{PREFIX}/counter"))
        .unwrap();
    let foreign_token = foreign
        .component_with_revision(foreign_entity, &foreign_type)
        .unwrap()
        .revision;
    let world = store.world_mut(id).unwrap();
    let a = world.create_entity().unwrap();
    let b = world.create_entity().unwrap();
    let component = world.component_type(&format!("{PREFIX}/counter")).unwrap();
    let token = world
        .component_with_revision(a, &component)
        .unwrap()
        .revision;
    for (entity, expected) in [(b, &token), (a, &foreign_token)] {
        assert!(matches!(
            world.compare_set_component(entity, &component, expected, value(1)),
            Err(Error::ComponentRevisionConflict)
        ));
    }
    assert!(matches!(
        world.compare_set_component(a, &component, &token, Value::Bool(true)),
        Err(Error::InvalidValue { .. })
    ));
    assert!(matches!(
        world.compare_set_component(foreign_entity, &component, &token, value(1)),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world.compare_set_component(a, &foreign_type, &token, value(1)),
        Err(Error::WorldMismatch { .. })
    ));
    assert_eq!(
        world
            .component_with_revision(a, &component)
            .unwrap()
            .revision,
        token
    );
    world
        .compare_set_component(a, &component, &token, value(1))
        .unwrap();
    world.delete_entity(a).unwrap();
    assert!(matches!(
        world.compare_set_component(a, &component, &token, value(2)),
        Err(Error::EntityNotFound { .. })
    ));
}

#[test]
fn batches_keep_earlier_successes_stop_on_error_and_return_previous_values() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let component = world.component_type(&format!("{PREFIX}/counter")).unwrap();
    let absent = world
        .component_with_revision(entity, &component)
        .unwrap()
        .revision;
    assert!(world.apply_component_batch(vec![]).unwrap().is_empty());
    let error = world
        .apply_component_batch(vec![
            ComponentMutation::Set {
                entity,
                component: component.clone(),
                value: value(1),
                expected: Some(absent.clone()),
            },
            ComponentMutation::Remove {
                entity,
                component: component.clone(),
                expected: Some(absent),
            },
            ComponentMutation::Set {
                entity,
                component: component.clone(),
                value: value(3),
                expected: None,
            },
        ])
        .unwrap_err();
    assert_eq!(error.failed_index, 1);
    assert_eq!(error.completed, [None]);
    assert!(matches!(error.error, Error::ComponentRevisionConflict));
    assert_eq!(
        world.component(entity, &component).unwrap(),
        Some(&value(1))
    );
    let result = world
        .apply_component_batch(vec![
            ComponentMutation::Set {
                entity,
                component: component.clone(),
                value: value(2),
                expected: None,
            },
            ComponentMutation::Remove {
                entity,
                component: component.clone(),
                expected: None,
            },
            ComponentMutation::Remove {
                entity,
                component: component.clone(),
                expected: None,
            },
        ])
        .unwrap();
    assert_eq!(result, [Some(value(1)), Some(value(2)), None]);
    let token = world
        .component_with_revision(entity, &component)
        .unwrap()
        .revision;
    let error = world
        .apply_component_batch(vec![
            ComponentMutation::Set {
                entity,
                component: component.clone(),
                value: Value::Bool(true),
                expected: None,
            },
            ComponentMutation::Set {
                entity,
                component: component.clone(),
                value: value(4),
                expected: None,
            },
        ])
        .unwrap_err();
    assert_eq!(error.failed_index, 0);
    assert!(error.completed.is_empty());
    assert!(matches!(error.error, Error::InvalidValue { .. }));
    assert_eq!(
        world
            .component_with_revision(entity, &component)
            .unwrap()
            .revision,
        token
    );
}

#[test]
fn deletion_publishes_entity_components_attachments_and_both_edge_indices_together() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let other = world.create_entity().unwrap();
    let component = world.component_type(&format!("{PREFIX}/counter")).unwrap();
    world.set_component(entity, &component, value(1)).unwrap();
    let behaviour = world
        .attach_behaviour(entity, &format!("{PREFIX}/worker"))
        .unwrap();
    let executable = world.executable_type(behaviour.concrete_type()).unwrap();
    let owner = world.connect_execution().unwrap();
    world.register_implementation(owner, &executable).unwrap();
    let relationship = world.relationship_type(&format!("{PREFIX}/link")).unwrap();
    world
        .add_relationship(entity, &relationship, other)
        .unwrap();
    world
        .add_relationship(other, &relationship, entity)
        .unwrap();
    world
        .add_relationship(entity, &relationship, entity)
        .unwrap();
    assert!(matches!(
        world.delete_entity(entity),
        Err(Error::DeclarationInUse(_))
    ));
    world.unregister_implementation(owner, &executable).unwrap();
    let store = RwLock::new(store);
    let (attempted, attempt) = mpsc::channel();
    thread::scope(|scope| {
        let read = store.read().unwrap();
        let writer = scope.spawn(|| {
            assert!(store.try_write().is_err());
            attempted.send(()).unwrap();
            store
                .write()
                .unwrap()
                .world_mut(id)
                .unwrap()
                .delete_entity(entity)
                .unwrap();
        });
        attempt.recv().unwrap();
        let world = read.world(id).unwrap();
        assert_eq!(
            world.component(entity, &component).unwrap(),
            Some(&value(1))
        );
        assert_eq!(world.behaviours(entity).unwrap().count(), 1);
        assert_eq!(world.relationships().count(), 3);
        assert_eq!(
            world
                .relationship_targets(other, &relationship)
                .unwrap()
                .collect::<Vec<_>>(),
            [entity]
        );
        assert_eq!(
            world
                .relationship_sources(other, &relationship)
                .unwrap()
                .collect::<Vec<_>>(),
            [entity]
        );
        drop(read);
        writer.join().unwrap();
        let read = store.read().unwrap();
        let world = read.world(id).unwrap();
        assert!(matches!(
            world.entity(entity.id()),
            Err(Error::EntityNotFound { .. })
        ));
        assert!(matches!(
            world.component(entity, &component),
            Err(Error::EntityNotFound { .. })
        ));
        assert!(matches!(
            world.behaviours(entity),
            Err(Error::EntityNotFound { .. })
        ));
        assert_eq!(world.relationships().count(), 0);
        assert_eq!(
            world
                .relationship_targets(other, &relationship)
                .unwrap()
                .count(),
            0
        );
        assert_eq!(
            world
                .relationship_sources(other, &relationship)
                .unwrap()
                .count(),
            0
        );
        let query = Query {
            filter: framework_runtime_core::EntityFilter {
                all: vec![Presence::Behaviour(executable)],
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(world.query(&query).unwrap().rows().is_empty());
        assert_eq!(world.entities().collect::<Vec<_>>(), [other]);
    });
}
