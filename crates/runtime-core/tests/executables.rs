use framework_runtime_core::{Error, InstanceStatus, Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};

const PREFIX: &str = "test:world@1.0.0";

fn setup() -> (WorldStore, framework_runtime_core::WorldId) {
    let packages = compile_packages(&[SchemaSource {
        name: "executables.framework",
        text: include_str!("../../../conformance/schemas/world/store.framework"),
    }])
    .unwrap();
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    store
        .world_mut(id)
        .unwrap()
        .install_packages(&packages)
        .unwrap();
    (store, id)
}

#[test]
fn attachments_exist_without_execution_and_discovery_returns_all_inherited_matches() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    assert_eq!(world.behaviours(entity).unwrap().count(), 0);
    let simulated = world
        .attach_behaviour(entity, &format!("{PREFIX}/simulated"))
        .unwrap();
    assert_eq!(
        world
            .attach_behaviour(entity, simulated.concrete_type())
            .unwrap(),
        simulated
    );
    let hardware = world
        .attach_behaviour(entity, &format!("{PREFIX}/hardware"))
        .unwrap();
    world
        .attach_behaviour(entity, &format!("{PREFIX}/unrelated"))
        .unwrap();
    assert_eq!(world.behaviours(entity).unwrap().count(), 3);
    let matches: Vec<_> = world
        .behaviours_implementing(entity, &format!("{PREFIX}/sensor"))
        .unwrap()
        .collect();
    assert_eq!(matches, [hardware, simulated]);
    assert_eq!(world.components(entity).unwrap().count(), 0);
}

#[test]
fn attachment_validation_preserves_existing_state_and_world_isolation() {
    let (mut store, id) = setup();
    let foreign_id = store.create_world().unwrap();
    let foreign = store
        .world_mut(foreign_id)
        .unwrap()
        .create_entity()
        .unwrap();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    assert!(matches!(
        world.attach_behaviour(foreign, &format!("{PREFIX}/simulated")),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world.attach_behaviour(entity, &format!("{PREFIX}/storage")),
        Err(Error::WrongTypeKind { .. })
    ));
    assert!(matches!(
        world.attach_behaviour(entity, "absent"),
        Err(Error::TypeNotFound(_))
    ));
    assert!(matches!(
        world.behaviours_implementing(entity, &format!("{PREFIX}/position")),
        Err(Error::WrongTypeKind { .. })
    ));
    assert_eq!(world.behaviours(entity).unwrap().count(), 0);
    assert_eq!(
        store
            .world(foreign_id)
            .unwrap()
            .behaviours(foreign)
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn singletons_are_explicit_idempotent_and_inspectable_without_execution() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    assert_eq!(world.services().count(), 0);
    assert_eq!(world.systems().count(), 0);
    let service = world
        .service_reference(&format!("{PREFIX}/storage"))
        .unwrap();
    let system = world
        .system_reference(&format!("{PREFIX}/movement"))
        .unwrap();
    assert_eq!(
        world.service_status(&service).unwrap(),
        InstanceStatus::Absent
    );
    assert_eq!(
        world.system_status(&system).unwrap(),
        InstanceStatus::Absent
    );
    let connection = world.connect_execution().unwrap();
    let service_type = world.executable_type(service.concrete_type()).unwrap();
    let system_type = world.executable_type(system.concrete_type()).unwrap();
    for executable in [&service_type, &system_type] {
        assert!(matches!(
            world.register_implementation(connection, executable),
            Err(Error::InstanceNotDeclared(_))
        ));
        assert_eq!(world.implementation_owner(executable).unwrap(), None);
    }
    for _ in 0..2 {
        assert_eq!(
            world.declare_service(service.concrete_type()).unwrap(),
            service
        );
        assert_eq!(
            world.declare_system(system.concrete_type()).unwrap(),
            system
        );
    }
    assert_eq!(
        world.services().collect::<Vec<_>>(),
        std::slice::from_ref(&service)
    );
    assert_eq!(
        world.systems().collect::<Vec<_>>(),
        std::slice::from_ref(&system)
    );
    assert_eq!(
        world.service_status(&service).unwrap(),
        InstanceStatus::Unavailable
    );
    assert_eq!(
        world.system_status(&system).unwrap(),
        InstanceStatus::Unavailable
    );
    assert_eq!(
        world
            .services_implementing(&format!("{PREFIX}/sensor"))
            .unwrap()
            .collect::<Vec<_>>(),
        [service]
    );
    assert_eq!(world.entities().count(), 0);
}

#[test]
fn disconnect_preserves_declarations_data_and_references_and_reconnect_restores_availability() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let behaviour = world
        .attach_behaviour(entity, &format!("{PREFIX}/simulated"))
        .unwrap();
    let service = world.declare_service(&format!("{PREFIX}/storage")).unwrap();
    let system = world.declare_system(&format!("{PREFIX}/movement")).unwrap();
    let component = world
        .component_type(&format!("{PREFIX}/references"))
        .unwrap();
    // References can be stored while their declared targets are unavailable.
    let value = Value::Record(std::collections::BTreeMap::from([
        ("entity".into(), Value::EntityRef(entity)),
        ("behaviour".into(), Value::BehaviourRef(behaviour.clone())),
        ("service".into(), Value::ServiceRef(service.clone())),
        ("blob".into(), Value::Blob(world.blob_reference(vec![7]))),
        (
            "history".into(),
            Value::named(
                format!("{PREFIX}/values/history"),
                Value::Record(std::collections::BTreeMap::from([(
                    "entities".into(),
                    Value::List(vec![]),
                )])),
            ),
        ),
    ]));
    world
        .set_component(entity, &component, value.clone())
        .unwrap();
    let types = [
        behaviour.concrete_type(),
        service.concrete_type(),
        system.concrete_type(),
    ]
    .map(|id| world.executable_type(id).unwrap());
    let owner = world.connect_execution().unwrap();
    for executable in &types {
        world.register_implementation(owner, executable).unwrap();
    }
    assert_eq!(
        world.behaviour_status(&behaviour).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(
        world.service_status(&service).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(
        world.system_status(&system).unwrap(),
        InstanceStatus::Available
    );
    // Idempotent declaration creation must also preserve live ownership.
    world
        .attach_behaviour(entity, behaviour.concrete_type())
        .unwrap();
    world.declare_service(service.concrete_type()).unwrap();
    world.declare_system(system.concrete_type()).unwrap();
    for executable in &types {
        assert_eq!(world.implementation_owner(executable).unwrap(), Some(owner));
    }
    world.disconnect_execution(owner).unwrap();
    assert_eq!(
        world.behaviour_status(&behaviour).unwrap(),
        InstanceStatus::Unavailable
    );
    assert_eq!(
        world.service_status(&service).unwrap(),
        InstanceStatus::Unavailable
    );
    assert_eq!(
        world.system_status(&system).unwrap(),
        InstanceStatus::Unavailable
    );
    assert_eq!(
        world.behaviours(entity).unwrap().collect::<Vec<_>>(),
        std::slice::from_ref(&behaviour)
    );
    assert_eq!(
        world.services().collect::<Vec<_>>(),
        std::slice::from_ref(&service)
    );
    assert_eq!(
        world.systems().collect::<Vec<_>>(),
        std::slice::from_ref(&system)
    );
    assert_eq!(world.component(entity, &component).unwrap(), Some(&value));
    for executable in &types {
        assert_eq!(world.implementation_owner(executable).unwrap(), None);
        assert!(matches!(
            world.register_implementation(owner, executable),
            Err(Error::ExecutionConnectionNotFound(_))
        ));
    }
    let reconnected = world.connect_execution().unwrap();
    assert_ne!(owner, reconnected);
    for executable in &types {
        world
            .register_implementation(reconnected, executable)
            .unwrap();
    }
    // A delayed disconnect of the old connection cannot revoke the replacement.
    world.disconnect_execution(owner).unwrap();
    assert_eq!(
        world.behaviour_status(&behaviour).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(
        world.service_status(&service).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(
        world.system_status(&system).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(world.component(entity, &component).unwrap(), Some(&value));
}

#[test]
fn registration_is_per_concrete_type_and_does_not_create_attachments_or_select_interfaces() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let simulated_type = world
        .executable_type(&format!("{PREFIX}/simulated"))
        .unwrap();
    let owner = world.connect_execution().unwrap();
    world
        .register_implementation(owner, &simulated_type)
        .unwrap();
    assert_eq!(world.entities().count(), 0);
    let first = world.create_entity().unwrap();
    let second = world.create_entity().unwrap();
    let address = world
        .behaviour_reference(first, simulated_type.id())
        .unwrap();
    assert_eq!(
        world.behaviour_status(&address).unwrap(),
        InstanceStatus::Absent
    );
    world.attach_behaviour(first, simulated_type.id()).unwrap();
    let second_address = world.attach_behaviour(second, simulated_type.id()).unwrap();
    let hardware = world
        .attach_behaviour(first, &format!("{PREFIX}/hardware"))
        .unwrap();
    assert_eq!(
        world.behaviour_status(&address).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(
        world.behaviour_status(&second_address).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(
        world.behaviour_status(&hardware).unwrap(),
        InstanceStatus::Unavailable
    );
    assert_eq!(
        world
            .behaviours_implementing(first, &format!("{PREFIX}/sensor"))
            .unwrap()
            .count(),
        2
    );
    world.disconnect_execution(owner).unwrap();
    assert_eq!(
        world.behaviour_status(&second_address).unwrap(),
        InstanceStatus::Unavailable
    );
}

#[test]
fn duplicate_registrations_never_replace_owners_and_disconnect_affects_only_its_owner() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let simulated = world
        .attach_behaviour(entity, &format!("{PREFIX}/simulated"))
        .unwrap();
    let hardware = world
        .attach_behaviour(entity, &format!("{PREFIX}/hardware"))
        .unwrap();
    let service = world.declare_service(&format!("{PREFIX}/storage")).unwrap();
    let system = world.declare_system(&format!("{PREFIX}/movement")).unwrap();
    let owner = world.connect_execution().unwrap();
    let other = world.connect_execution().unwrap();
    let types = [
        simulated.concrete_type(),
        service.concrete_type(),
        system.concrete_type(),
    ]
    .map(|id| world.executable_type(id).unwrap());
    for executable in &types {
        world.register_implementation(owner, executable).unwrap();
        for duplicate in [owner, other] {
            assert!(matches!(
                world.register_implementation(duplicate, executable),
                Err(Error::ImplementationAlreadyRegistered(_))
            ));
        }
        assert_eq!(world.implementation_owner(executable).unwrap(), Some(owner));
    }
    let hardware_type = world.executable_type(hardware.concrete_type()).unwrap();
    world
        .register_implementation(other, &hardware_type)
        .unwrap();
    world.disconnect_execution(owner).unwrap();
    assert_eq!(
        world.behaviour_status(&hardware).unwrap(),
        InstanceStatus::Available
    );
    for executable in &types {
        world.register_implementation(other, executable).unwrap();
    }
    assert_eq!(
        world.behaviour_status(&simulated).unwrap(),
        InstanceStatus::Available
    );
    world.disconnect_execution(other).unwrap();
    assert_eq!(
        world.behaviour_status(&hardware).unwrap(),
        InstanceStatus::Unavailable
    );
}

#[test]
fn registrations_and_all_instance_kinds_are_world_bound() {
    let (mut store, a) = setup();
    let packages = store.world(a).unwrap().package(PREFIX).unwrap().clone();
    // Compile the same bundle for another world; schema identity does not share state.
    let b = store.create_world().unwrap();
    let schemas = compile_packages(&[SchemaSource {
        name: "world.framework",
        text: include_str!("../../../conformance/schemas/world/store.framework"),
    }])
    .unwrap();
    store
        .world_mut(b)
        .unwrap()
        .install_packages(&schemas)
        .unwrap();
    assert_eq!(
        store
            .world(b)
            .unwrap()
            .package(PREFIX)
            .unwrap()
            .fingerprint(),
        packages.fingerprint()
    );
    let world_a = store.world_mut(a).unwrap();
    let entity = world_a.create_entity().unwrap();
    let behaviour = world_a
        .attach_behaviour(entity, &format!("{PREFIX}/simulated"))
        .unwrap();
    let service = world_a
        .declare_service(&format!("{PREFIX}/storage"))
        .unwrap();
    let system = world_a
        .declare_system(&format!("{PREFIX}/movement"))
        .unwrap();
    let executable = world_a.executable_type(service.concrete_type()).unwrap();
    let owner = world_a.connect_execution().unwrap();
    world_a.register_implementation(owner, &executable).unwrap();
    let world_b = store.world_mut(b).unwrap();
    let local_owner = world_b.connect_execution().unwrap();
    let local_type = world_b.executable_type(service.concrete_type()).unwrap();
    assert!(matches!(
        world_b.behaviour_status(&behaviour),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.service_status(&service),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.system_status(&system),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.register_implementation(owner, &local_type),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.register_implementation(local_owner, &executable),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.implementation_owner(&executable),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world_b.disconnect_execution(owner),
        Err(Error::WorldMismatch { .. })
    ));
    let local_service = world_b.service_reference(service.concrete_type()).unwrap();
    assert_eq!(
        world_b.service_status(&local_service).unwrap(),
        InstanceStatus::Absent
    );
    world_b.declare_service(service.concrete_type()).unwrap();
    world_b
        .register_implementation(local_owner, &local_type)
        .unwrap();
    world_b.disconnect_execution(local_owner).unwrap();
    assert_eq!(
        store.world(a).unwrap().service_status(&service).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(
        store
            .world(b)
            .unwrap()
            .service_status(&local_service)
            .unwrap(),
        InstanceStatus::Unavailable
    );
}

#[test]
fn non_executable_schemas_and_wrong_singleton_kinds_are_rejected_without_state_changes() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    for name in ["sensor", "position", "parent"] {
        assert!(matches!(
            world.executable_type(&format!("{PREFIX}/{name}")),
            Err(Error::NotExecutable { .. })
        ));
    }
    assert!(matches!(
        world.executable_type("absent"),
        Err(Error::TypeNotFound(_))
    ));
    assert!(matches!(
        world.declare_service(&format!("{PREFIX}/movement")),
        Err(Error::WrongTypeKind { .. })
    ));
    assert!(matches!(
        world.declare_system(&format!("{PREFIX}/storage")),
        Err(Error::WrongTypeKind { .. })
    ));
    assert!(matches!(
        world.declare_service("absent"),
        Err(Error::TypeNotFound(_))
    ));
    assert!(matches!(
        world.declare_system("absent"),
        Err(Error::TypeNotFound(_))
    ));
    assert!(matches!(
        world.services_implementing(&format!("{PREFIX}/storage")),
        Err(Error::WrongTypeKind { .. })
    ));
    assert_eq!(world.services().count(), 0);
    assert_eq!(world.systems().count(), 0);
}

#[test]
fn exact_versioned_types_and_multiple_services_sharing_an_interface_coexist() {
    let packages = compile_packages(&[
        SchemaSource {
            name: "v1.framework",
            text: "package test:executables@1.0.0; interface base; interface derived implements base; service first implements derived; service second implements derived; behaviour worker; system ticker;",
        },
        SchemaSource {
            name: "v2.framework",
            text: "package test:executables@2.0.0; interface base; interface derived implements base; service first implements derived; service second implements derived; behaviour worker; system ticker;",
        },
    ]).unwrap();
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    let world = store.world_mut(id).unwrap();
    world.install_packages(&packages).unwrap();
    let entity = world.create_entity().unwrap();
    let owner = world.connect_execution().unwrap();
    for version in ["1.0.0", "2.0.0"] {
        let prefix = format!("test:executables@{version}");
        world
            .attach_behaviour(entity, &format!("{prefix}/worker"))
            .unwrap();
        world.declare_system(&format!("{prefix}/ticker")).unwrap();
        world.declare_service(&format!("{prefix}/first")).unwrap();
        world.declare_service(&format!("{prefix}/second")).unwrap();
        for name in ["worker", "ticker", "first", "second"] {
            let executable = world.executable_type(&format!("{prefix}/{name}")).unwrap();
            world.register_implementation(owner, &executable).unwrap();
        }
        let matches: Vec<_> = world
            .services_implementing(&format!("{prefix}/base"))
            .unwrap()
            .collect();
        assert_eq!(matches.len(), 2);
        assert!(
            matches
                .iter()
                .all(|service| service.concrete_type().starts_with(&prefix))
        );
    }
    assert_eq!(world.behaviours(entity).unwrap().count(), 2);
    assert_eq!(world.systems().count(), 2);
    assert_eq!(world.services().count(), 4);
    // Schema reinstall is idempotent and preserves declarations and registrations.
    world.install_packages(&packages).unwrap();
    for service in world.services() {
        assert_eq!(
            world.service_status(&service).unwrap(),
            InstanceStatus::Available
        );
    }
}
