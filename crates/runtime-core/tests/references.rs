use framework_runtime_core::{Error, InstanceStatus, Value, WorldId, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use std::collections::BTreeMap;

const SERVICE: &str = "test:references@1.0.0/worker";
const SYSTEM: &str = "test:references@1.0.0/tick";
const LINKS: &str = "test:references@1.0.0/links";
const BEHAVIOUR: &str = "test:references@1.0.0/sensor";
const SCHEMA: &str = "package test:references@1.0.0; interface base; interface callable implements base; service worker implements callable; system tick; behaviour sensor implements callable; behaviour unrelated; component links { service: service-ref<callable> } component behaviour-links { targets: list<option<behaviour-ref<base>>> }";

fn setup() -> (WorldStore, WorldId) {
    let schemas = compile_packages(&[SchemaSource {
        name: "references.framework",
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
fn singleton_removal_requires_unregistration_and_old_service_references_resolve_after_redeclaration()
 {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let service = world.declare_service(SERVICE).unwrap();
    let system = world.declare_system(SYSTEM).unwrap();
    let service_type = world.executable_type(SERVICE).unwrap();
    let system_type = world.executable_type(SYSTEM).unwrap();
    let owner = world.connect_execution().unwrap();
    world.register_implementation(owner, &service_type).unwrap();
    world.register_implementation(owner, &system_type).unwrap();
    let entity = world.create_entity().unwrap();
    let links = world.component_type(LINKS).unwrap();
    let value = Value::Record(BTreeMap::from([(
        "service".into(),
        Value::ServiceRef(service.clone()),
    )]));
    world.set_component(entity, &links, value.clone()).unwrap();
    assert!(matches!(
        world.remove_service(&service),
        Err(Error::DeclarationInUse(_))
    ));
    assert!(matches!(
        world.remove_system(&system),
        Err(Error::DeclarationInUse(_))
    ));
    assert_eq!(
        world.service_status(&service).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(
        world.system_status(&system).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(world.component(entity, &links).unwrap(), Some(&value));

    assert!(
        world
            .unregister_implementation(owner, &service_type)
            .unwrap()
    );
    assert!(
        !world
            .unregister_implementation(owner, &service_type)
            .unwrap()
    );
    assert!(world.remove_service(&service).unwrap());
    assert!(!world.remove_service(&service).unwrap());
    assert_eq!(
        world.service_status(&service).unwrap(),
        InstanceStatus::Absent
    );
    assert!(matches!(
        world.resolve_service(&service),
        Err(Error::InstanceNotDeclared(_))
    ));
    assert_eq!(world.component(entity, &links).unwrap(), Some(&value));
    assert_eq!(
        world.system_status(&system).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(world.declare_service(SERVICE).unwrap(), service);
    assert_eq!(
        world.service_status(&service).unwrap(),
        InstanceStatus::Unavailable
    );
    assert!(matches!(
        world.resolve_service(&service),
        Err(Error::ImplementationUnavailable(_))
    ));
    world.register_implementation(owner, &service_type).unwrap();
    let Value::Record(fields) = world.component(entity, &links).unwrap().unwrap() else {
        panic!("expected stored reference record")
    };
    let Value::ServiceRef(stored_reference) = &fields["service"] else {
        panic!("expected service reference")
    };
    assert_eq!(
        world.service_status(stored_reference).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(world.resolve_service(stored_reference).unwrap(), owner);

    world.disconnect_execution(owner).unwrap();
    assert!(world.remove_system(&system).unwrap());
    assert!(!world.remove_system(&system).unwrap());
    assert_eq!(
        world.system_status(&system).unwrap(),
        InstanceStatus::Absent
    );
    assert_eq!(world.declare_system(SYSTEM).unwrap(), system);
    assert_eq!(
        world.system_status(&system).unwrap(),
        InstanceStatus::Unavailable
    );
}

#[test]
fn only_the_registration_owner_can_unregister_and_stale_disconnect_cannot_revoke_replacement() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let service = world.declare_service(SERVICE).unwrap();
    let executable = world.executable_type(SERVICE).unwrap();
    let owner = world.connect_execution().unwrap();
    let other = world.connect_execution().unwrap();
    world.register_implementation(owner, &executable).unwrap();
    assert!(matches!(
        world.unregister_implementation(other, &executable),
        Err(Error::ImplementationNotOwned { .. })
    ));
    assert_eq!(
        world.implementation_owner(&executable).unwrap(),
        Some(owner)
    );
    assert!(matches!(
        world.remove_service(&service),
        Err(Error::DeclarationInUse(_))
    ));
    world.unregister_implementation(owner, &executable).unwrap();
    world.register_implementation(other, &executable).unwrap();
    world.disconnect_execution(owner).unwrap();
    assert!(matches!(
        world.unregister_implementation(owner, &executable),
        Err(Error::ExecutionConnectionNotFound(_))
    ));
    assert_eq!(
        world.implementation_owner(&executable).unwrap(),
        Some(other)
    );
    assert!(matches!(
        world.remove_service(&service),
        Err(Error::DeclarationInUse(_))
    ));
}

#[test]
fn removal_and_unregistration_reject_foreign_handles_before_changing_state() {
    let (mut store, a) = setup();
    let b = store.create_world().unwrap();
    let schemas = compile_packages(&[SchemaSource {
        name: "references.framework",
        text: SCHEMA,
    }])
    .unwrap();
    store
        .world_mut(b)
        .unwrap()
        .install_packages(&schemas)
        .unwrap();
    let world_a = store.world_mut(a).unwrap();
    let service = world_a.declare_service(SERVICE).unwrap();
    let system = world_a.declare_system(SYSTEM).unwrap();
    let owner = world_a.connect_execution().unwrap();
    let executable = world_a.executable_type(SERVICE).unwrap();
    world_a.register_implementation(owner, &executable).unwrap();
    let world_b = store.world_mut(b).unwrap();
    let local_owner = world_b.connect_execution().unwrap();
    let local_type = world_b.executable_type(SERVICE).unwrap();
    assert!(matches!(
        world_b.remove_service(&service),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.remove_system(&system),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.resolve_service(&service),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.unregister_implementation(owner, &local_type),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.unregister_implementation(local_owner, &executable),
        Err(Error::WorldMismatch { .. })
    ));
    assert_eq!(
        store.world(a).unwrap().service_status(&service).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(
        store.world(a).unwrap().system_status(&system).unwrap(),
        InstanceStatus::Unavailable
    );
}

#[test]
fn stored_inherited_behaviour_references_resolve_after_detach_and_reattach() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let target = world.create_entity().unwrap();
    let observer = world.create_entity().unwrap();
    let address = world.attach_behaviour(target, BEHAVIOUR).unwrap();
    let links = world
        .component_type("test:references@1.0.0/behaviour-links")
        .unwrap();
    let value = Value::Record(BTreeMap::from([(
        "targets".into(),
        Value::List(vec![Value::Option(Some(Box::new(Value::BehaviourRef(
            address.clone(),
        ))))]),
    )]));
    world
        .set_component(observer, &links, value.clone())
        .unwrap();
    assert_eq!(world.resolve_entity(target).unwrap(), target);
    assert!(matches!(
        world.resolve_behaviour(&address),
        Err(Error::ImplementationUnavailable(_))
    ));
    let executable = world.executable_type(BEHAVIOUR).unwrap();
    let owner = world.connect_execution().unwrap();
    world.register_implementation(owner, &executable).unwrap();
    assert_eq!(world.resolve_behaviour(&address).unwrap(), owner);
    assert!(matches!(
        world.detach_behaviour(&address),
        Err(Error::DeclarationInUse(_))
    ));
    assert_eq!(world.behaviours(target).unwrap().count(), 1);
    world.unregister_implementation(owner, &executable).unwrap();
    assert!(world.detach_behaviour(&address).unwrap());
    assert!(!world.detach_behaviour(&address).unwrap());
    assert!(matches!(
        world.resolve_behaviour(&address),
        Err(Error::InstanceNotDeclared(_))
    ));
    assert_eq!(world.component(observer, &links).unwrap(), Some(&value));
    assert_eq!(world.attach_behaviour(target, BEHAVIOUR).unwrap(), address);
    world.register_implementation(owner, &executable).unwrap();
    assert_eq!(world.resolve_behaviour(&address).unwrap(), owner);
    assert_eq!(world.component(observer, &links).unwrap(), Some(&value));

    let incompatible = world
        .behaviour_reference(target, "test:references@1.0.0/unrelated")
        .unwrap();
    let invalid = Value::Record(BTreeMap::from([(
        "targets".into(),
        Value::List(vec![Value::Option(Some(Box::new(Value::BehaviourRef(
            incompatible,
        ))))]),
    )]));
    assert!(matches!(
        world.set_component(observer, &links, invalid),
        Err(Error::InvalidValue { .. })
    ));
    assert_eq!(world.component(observer, &links).unwrap(), Some(&value));
}
