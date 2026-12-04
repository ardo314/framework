use framework_runtime_core::{Error, InstanceStatus, Value, WorldId, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use std::collections::BTreeMap;

const PREFIX: &str = "test:graph@1.0.0";
const SCHEMA: &str = "package test:graph@1.0.0; relationship parent; relationship contains; interface sensor; behaviour simulated implements sensor; component label { name: string } component links { entity: entity-ref, behaviour: behaviour-ref<sensor> }";

fn setup() -> (WorldStore, WorldId) {
    let schemas = compile_packages(&[SchemaSource {
        name: "graph.framework",
        text: SCHEMA,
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

#[test]
fn relationship_types_require_installed_schemas_and_remain_world_bound() {
    let schemas = compile_packages(&[SchemaSource {
        name: "relationships.framework",
        text: "package test:graph@1.0.0; relationship parent; component label { name: string }",
    }])
    .unwrap();
    let mut store = WorldStore::new().unwrap();
    let a = store.create_world().unwrap();
    let b = store.create_world().unwrap();
    let type_id = "test:graph@1.0.0/parent";
    assert!(matches!(
        store.world(a).unwrap().relationship_type(type_id),
        Err(Error::TypeNotFound(_))
    ));
    store
        .world_mut(a)
        .unwrap()
        .install_packages(&schemas)
        .unwrap();
    let relationship = store.world(a).unwrap().relationship_type(type_id).unwrap();
    assert_eq!(relationship.world(), a);
    assert_eq!(relationship.id(), type_id);
    assert!(matches!(
        store
            .world(a)
            .unwrap()
            .relationship_type("test:graph@1.0.0/label"),
        Err(Error::WrongTypeKind { .. })
    ));
    assert!(matches!(
        store.world(b).unwrap().relationship_type(type_id),
        Err(Error::TypeNotFound(_))
    ));
    store
        .world_mut(b)
        .unwrap()
        .install_packages(&schemas)
        .unwrap();
    assert_ne!(
        relationship,
        store.world(b).unwrap().relationship_type(type_id).unwrap()
    );
    assert_eq!(store.world(a).unwrap().entities().count(), 0);
}

#[test]
fn directed_tuples_are_idempotent_and_support_multiple_targets_cycles_and_self_edges() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let a = world.create_entity().unwrap();
    let b = world.create_entity().unwrap();
    let c = world.create_entity().unwrap();
    let parent = world
        .relationship_type(&format!("{PREFIX}/parent"))
        .unwrap();
    let contains = world
        .relationship_type(&format!("{PREFIX}/contains"))
        .unwrap();
    assert!(world.add_relationship(a, &parent, b).unwrap());
    assert!(!world.add_relationship(a, &parent, b).unwrap());
    assert!(world.add_relationship(b, &parent, a).unwrap());
    assert!(world.add_relationship(a, &parent, a).unwrap());
    assert!(world.add_relationship(a, &parent, c).unwrap());
    assert!(world.add_relationship(a, &contains, b).unwrap());
    assert_eq!(world.relationships().count(), 5);
    assert_eq!(
        world
            .relationship_targets(a, &parent)
            .unwrap()
            .collect::<Vec<_>>(),
        [a, b, c]
    );
    assert_eq!(
        world
            .relationship_sources(a, &parent)
            .unwrap()
            .collect::<Vec<_>>(),
        [a, b]
    );
    assert_eq!(
        world
            .relationship_sources(b, &contains)
            .unwrap()
            .collect::<Vec<_>>(),
        [a]
    );
    assert!(world.remove_relationship(a, &parent, b).unwrap());
    assert!(!world.remove_relationship(a, &parent, b).unwrap());
    assert_eq!(
        world
            .relationship_targets(a, &parent)
            .unwrap()
            .collect::<Vec<_>>(),
        [a, c]
    );
    assert_eq!(world.relationship_sources(b, &parent).unwrap().count(), 0);
    // The reverse direction and the other nominal type remain independent.
    assert_eq!(
        world
            .relationship_targets(b, &parent)
            .unwrap()
            .collect::<Vec<_>>(),
        [a]
    );
    assert_eq!(
        world
            .relationship_targets(a, &contains)
            .unwrap()
            .collect::<Vec<_>>(),
        [b]
    );
    assert!(world.relationships().all(|edge| edge.source().world() == id
        && edge.target().world() == id
        && edge.relationship_type().world() == id));
}

#[test]
fn deletion_checks_all_preconditions_then_cleans_both_edge_directions_and_preserves_dangling_values()
 {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let target = world.create_entity().unwrap();
    let observer = world.create_entity().unwrap();
    let survivor = world.create_entity().unwrap();
    let parent = world
        .relationship_type(&format!("{PREFIX}/parent"))
        .unwrap();
    let contains = world
        .relationship_type(&format!("{PREFIX}/contains"))
        .unwrap();
    for (source, kind, destination) in [
        (target, &parent, target),
        (target, &parent, observer),
        (observer, &parent, target),
        (survivor, &contains, target),
        (observer, &parent, survivor),
    ] {
        world.add_relationship(source, kind, destination).unwrap();
    }
    // More than one attachment ensures validation happens before any removal.
    let extra = compile_packages(&[SchemaSource {
        name: "extra.framework",
        text: "package test:extra@1.0.0; behaviour first;",
    }])
    .unwrap();
    world.install_packages(&extra).unwrap();
    world
        .attach_behaviour(target, "test:extra@1.0.0/first")
        .unwrap();
    let behaviour = world
        .attach_behaviour(target, &format!("{PREFIX}/simulated"))
        .unwrap();
    let executable = world.executable_type(behaviour.concrete_type()).unwrap();
    let connection = world.connect_execution().unwrap();
    world
        .register_implementation(connection, &executable)
        .unwrap();
    let links = world.component_type(&format!("{PREFIX}/links")).unwrap();
    let value = Value::Record(BTreeMap::from([
        ("entity".into(), Value::EntityRef(target)),
        ("behaviour".into(), Value::BehaviourRef(behaviour.clone())),
    ]));
    world
        .set_component(observer, &links, value.clone())
        .unwrap();
    let label = world.component_type(&format!("{PREFIX}/label")).unwrap();
    let label_value = Value::Record(BTreeMap::from([(
        "name".into(),
        Value::String("target".into()),
    )]));
    world
        .set_component(target, &label, label_value.clone())
        .unwrap();
    let before: Vec<_> = world.relationships().collect();
    assert!(matches!(
        world.delete_entity(target),
        Err(Error::DeclarationInUse(_))
    ));
    assert_eq!(world.relationships().collect::<Vec<_>>(), before);
    assert_eq!(world.component(target, &label).unwrap(), Some(&label_value));
    assert_eq!(world.behaviours(target).unwrap().count(), 2);
    assert_eq!(
        world.behaviour_status(&behaviour).unwrap(),
        InstanceStatus::Available
    );
    world
        .unregister_implementation(connection, &executable)
        .unwrap();
    world.delete_entity(target).unwrap();
    assert_eq!(world.entities().collect::<Vec<_>>(), [observer, survivor]);
    assert_eq!(world.relationships().count(), 1);
    assert_eq!(
        world
            .relationship_targets(observer, &parent)
            .unwrap()
            .collect::<Vec<_>>(),
        [survivor]
    );
    assert_eq!(
        world
            .relationship_sources(observer, &parent)
            .unwrap()
            .count(),
        0
    );
    assert_eq!(
        world
            .relationship_targets(survivor, &contains)
            .unwrap()
            .count(),
        0
    );
    assert_eq!(
        world
            .relationship_sources(survivor, &parent)
            .unwrap()
            .collect::<Vec<_>>(),
        [observer]
    );
    assert_eq!(world.component(observer, &links).unwrap(), Some(&value));
    assert!(matches!(
        world.resolve_entity(target),
        Err(Error::EntityNotFound { .. })
    ));
    assert!(matches!(
        world.resolve_behaviour(&behaviour),
        Err(Error::EntityNotFound { .. })
    ));
    assert!(matches!(
        world.delete_entity(target),
        Err(Error::EntityNotFound { .. })
    ));
    assert!(matches!(
        world.add_relationship(observer, &parent, target),
        Err(Error::EntityNotFound { .. })
    ));
    assert_eq!(world.relationships().count(), 1);
    let replacement = world.create_entity().unwrap();
    assert_ne!(replacement.id(), target.id());
    world
        .attach_behaviour(replacement, behaviour.concrete_type())
        .unwrap();
    world
        .register_implementation(connection, &executable)
        .unwrap();
    assert!(matches!(
        world.resolve_behaviour(&behaviour),
        Err(Error::EntityNotFound { .. })
    ));
    // Replacing ordinary component data does not turn a dangling address into a selector.
    world.set_component(observer, &links, value).unwrap();
}

#[test]
fn foreign_edges_and_deletions_are_rejected_without_touching_either_world() {
    let (mut store, a) = setup();
    let b = store.create_world().unwrap();
    let schemas = compile_packages(&[SchemaSource {
        name: "graph.framework",
        text: SCHEMA,
    }])
    .unwrap();
    store
        .world_mut(b)
        .unwrap()
        .install_packages(&schemas)
        .unwrap();
    let entity_a = store.world_mut(a).unwrap().create_entity().unwrap();
    let type_a = store
        .world(a)
        .unwrap()
        .relationship_type(&format!("{PREFIX}/parent"))
        .unwrap();
    let entity_b = store.world_mut(b).unwrap().create_entity().unwrap();
    assert_eq!(entity_a.id(), entity_b.id());
    let world_b = store.world_mut(b).unwrap();
    let type_b = world_b.relationship_type(type_a.id()).unwrap();
    assert!(matches!(
        world_b.add_relationship(entity_a, &type_b, entity_b),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.add_relationship(entity_b, &type_b, entity_a),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.add_relationship(entity_b, &type_a, entity_b),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.relationship_targets(entity_b, &type_a),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.relationship_sources(entity_a, &type_b),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.delete_entity(entity_a),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.resolve_entity(entity_a),
        Err(Error::WorldMismatch { .. })
    ));
    world_b
        .add_relationship(entity_b, &type_b, entity_b)
        .unwrap();
    assert!(matches!(
        world_b.remove_relationship(entity_b, &type_a, entity_b),
        Err(Error::WorldMismatch { .. })
    ));
    assert_eq!(world_b.relationships().count(), 1);
    assert_eq!(
        store.world(a).unwrap().resolve_entity(entity_a).unwrap(),
        entity_a
    );
    assert_eq!(store.world(a).unwrap().relationships().count(), 0);
}

#[test]
fn exact_relationship_versions_and_explicit_reconstruction_keep_worlds_independent() {
    let (mut store, a) = setup();
    let schemas = compile_packages(&[
        SchemaSource {
            name: "graph.framework",
            text: SCHEMA,
        },
        SchemaSource {
            name: "v2.framework",
            text: "package test:graph@2.0.0; relationship parent;",
        },
    ])
    .unwrap();
    store
        .world_mut(a)
        .unwrap()
        .install_packages(&schemas)
        .unwrap();
    let world_a = store.world_mut(a).unwrap();
    let source = world_a.create_entity().unwrap();
    let target = world_a.create_entity().unwrap();
    let old = world_a
        .relationship_type(&format!("{PREFIX}/parent"))
        .unwrap();
    let new = world_a
        .relationship_type("test:graph@2.0.0/parent")
        .unwrap();
    world_a.add_relationship(source, &old, target).unwrap();
    world_a.add_relationship(source, &new, target).unwrap();
    let edges: Vec<_> = world_a.relationships().collect();
    let b = store.create_world().unwrap();
    let world_b = store.world_mut(b).unwrap();
    world_b.install_packages(&schemas).unwrap();
    let source_b = world_b.create_entity().unwrap();
    let target_b = world_b.create_entity().unwrap();
    assert_eq!(source_b.id(), source.id());
    assert_eq!(target_b.id(), target.id());
    // Explicitly reconstruct local addresses; this is not a clone/export API.
    for edge in &edges {
        let local_source = world_b.entity(edge.source().id()).unwrap();
        let local_target = world_b.entity(edge.target().id()).unwrap();
        let local_type = world_b
            .relationship_type(edge.relationship_type().id())
            .unwrap();
        world_b
            .add_relationship(local_source, &local_type, local_target)
            .unwrap();
    }
    assert_eq!(world_b.relationships().count(), 2);
    let local_old = world_b.relationship_type(old.id()).unwrap();
    world_b
        .remove_relationship(source_b, &local_old, target_b)
        .unwrap();
    assert_eq!(
        world_b
            .relationship_targets(source_b, &local_old)
            .unwrap()
            .count(),
        0
    );
    let local_new = world_b.relationship_type(new.id()).unwrap();
    assert_eq!(
        world_b
            .relationship_targets(source_b, &local_new)
            .unwrap()
            .collect::<Vec<_>>(),
        [target_b]
    );
    assert_eq!(
        store.world(a).unwrap().relationships().collect::<Vec<_>>(),
        edges
    );
}
