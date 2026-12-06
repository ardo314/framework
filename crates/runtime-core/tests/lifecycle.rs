use framework_runtime_core::{
    BehaviourRef, ComponentType, EntityHandle, Error, ExecutionConnection, ExecutionDirective,
    InstanceStatus, PluginLifecycleStatus, Query, ServiceRef, SystemRef, Value, WorldId,
    WorldState, WorldStore,
};
use framework_schema::{SchemaSource, compile_packages};
use std::collections::BTreeMap;

const PREFIX: &str = "test:lifecycle@1.0.0";
const SCHEMA: &str = "package test:lifecycle@1.0.0; component counter { value: u64 } behaviour device; service worker; service backup; system tick; relationship link;";

struct Fixture {
    store: WorldStore,
    id: WorldId,
    owner: ExecutionConnection,
    entity: EntityHandle,
    component: ComponentType,
    behaviour: BehaviourRef,
    service: ServiceRef,
    system: SystemRef,
}

impl Fixture {
    fn new() -> Self {
        let schemas = compile_packages(&[SchemaSource {
            name: "lifecycle.framework",
            text: SCHEMA,
        }])
        .unwrap();
        let mut store = WorldStore::new().unwrap();
        let id = store.create_world().unwrap();
        let world = store.world_mut(id).unwrap();
        world.install_packages(&schemas).unwrap();
        let entity = world.create_entity().unwrap();
        let component = world.component_type(&format!("{PREFIX}/counter")).unwrap();
        world.set_component(entity, &component, value(1)).unwrap();
        let behaviour = world
            .attach_behaviour(entity, &format!("{PREFIX}/device"))
            .unwrap();
        let service = world.declare_service(&format!("{PREFIX}/worker")).unwrap();
        let system = world.declare_system(&format!("{PREFIX}/tick")).unwrap();
        let owner = world.connect_execution().unwrap();
        for concrete in [
            behaviour.concrete_type(),
            service.concrete_type(),
            system.concrete_type(),
        ] {
            let executable = world.executable_type(concrete).unwrap();
            world.register_implementation(owner, &executable).unwrap();
        }
        Self {
            store,
            id,
            owner,
            entity,
            component,
            behaviour,
            service,
            system,
        }
    }
}

fn value(number: u64) -> Value {
    Value::Record(BTreeMap::from([("value".into(), Value::U64(number))]))
}

#[test]
fn inactive_worlds_are_editable_and_registration_discovery_does_not_authorize_execution() {
    let mut f = Fixture::new();
    let world = f.store.world_mut(f.id).unwrap();
    assert_eq!(world.state(), WorldState::Inactive);
    assert_eq!(
        world.behaviour_status(&f.behaviour).unwrap(),
        InstanceStatus::Available
    );
    assert_eq!(world.resolve_behaviour(&f.behaviour).unwrap(), f.owner);
    assert_eq!(world.resolve_service(&f.service).unwrap(), f.owner);
    for result in [
        world.admit_behaviour(&f.behaviour),
        world.admit_service(&f.service),
        world.admit_system(&f.system),
    ] {
        assert!(matches!(
            result,
            Err(Error::WorldExecutionDisabled(WorldState::Inactive))
        ));
    }
    let request = world.lifecycle_request();
    world
        .report_lifecycle(f.owner, request, PluginLifecycleStatus::Ready)
        .unwrap();
    assert!(matches!(
        world.admit_service(&f.service),
        Err(Error::WorldExecutionDisabled(_))
    ));
    world
        .set_component(f.entity, &f.component, value(2))
        .unwrap();
    let query = Query {
        project: vec![f.component.clone()],
        ..Default::default()
    };
    assert_eq!(
        world.query(&query).unwrap().rows()[0].components,
        [Some(&value(2))]
    );
    let entity = world.create_entity().unwrap();
    let relationship = world.relationship_type(&format!("{PREFIX}/link")).unwrap();
    world
        .add_relationship(f.entity, &relationship, entity)
        .unwrap();
    world.delete_entity(entity).unwrap();
    assert_eq!(world.relationships().count(), 0);
    assert_eq!(world.state(), WorldState::Inactive);
    world.start().unwrap();
    assert_eq!(
        world.plugin_lifecycle_status(f.owner).unwrap(),
        &PluginLifecycleStatus::Pending
    );
    assert!(matches!(
        world.admit_service(&f.service),
        Err(Error::PluginNotReady(_))
    ));
}

#[test]
fn start_is_immediate_and_ready_plugins_run_without_waiting_for_other_plugins() {
    let mut f = Fixture::new();
    let world = f.store.world_mut(f.id).unwrap();
    let other = world.connect_execution().unwrap();
    let backup = world.declare_service(&format!("{PREFIX}/backup")).unwrap();
    let executable = world.executable_type(backup.concrete_type()).unwrap();
    world.register_implementation(other, &executable).unwrap();
    let request = world.start().unwrap();
    assert_eq!(world.state(), WorldState::Running);
    assert_eq!(request.world(), f.id);
    assert_eq!(request.state(), WorldState::Running);
    assert!(matches!(
        world.admit_service(&f.service),
        Err(Error::PluginNotReady(_))
    ));
    world
        .report_lifecycle(f.owner, request, PluginLifecycleStatus::Ready)
        .unwrap();
    assert_eq!(
        world.admit_behaviour(&f.behaviour).unwrap().connection(),
        f.owner
    );
    assert_eq!(
        world.admit_service(&f.service).unwrap().connection(),
        f.owner
    );
    assert_eq!(world.admit_system(&f.system).unwrap().connection(), f.owner);
    assert_eq!(
        world.plugin_lifecycle_status(other).unwrap(),
        &PluginLifecycleStatus::Pending
    );
    assert!(matches!(
        world.admit_service(&backup),
        Err(Error::PluginNotReady(_))
    ));
    world
        .report_lifecycle(
            other,
            request,
            PluginLifecycleStatus::Failed("device unavailable".into()),
        )
        .unwrap();
    assert!(world.admit_service(&f.service).is_ok());
    assert!(matches!(
        world.admit_service(&backup),
        Err(Error::PluginNotReady(_))
    ));
    assert_eq!(world.start().unwrap(), request);
    assert_eq!(
        world.plugin_lifecycle_status(f.owner).unwrap(),
        &PluginLifecycleStatus::Ready
    );
    world
        .report_lifecycle(other, request, PluginLifecycleStatus::Ready)
        .unwrap();
    assert!(world.admit_service(&backup).is_ok());
}

#[test]
fn pause_blocks_new_work_but_permits_existing_work_and_requires_fresh_readiness_on_resume() {
    let mut f = Fixture::new();
    let world = f.store.world_mut(f.id).unwrap();
    let start = world.start().unwrap();
    world
        .report_lifecycle(f.owner, start, PluginLifecycleStatus::Ready)
        .unwrap();
    let permit = world.admit_system(&f.system).unwrap();
    let pause = world.pause().unwrap();
    assert_eq!(world.state(), WorldState::Paused);
    assert_eq!(
        world.execution_directive(&permit).unwrap(),
        ExecutionDirective::Continue
    );
    assert!(matches!(
        world.admit_system(&f.system),
        Err(Error::WorldExecutionDisabled(WorldState::Paused))
    ));
    assert_eq!(
        world.plugin_lifecycle_status(f.owner).unwrap(),
        &PluginLifecycleStatus::Pending
    );
    assert!(matches!(
        world.report_lifecycle(f.owner, start, PluginLifecycleStatus::Ready),
        Err(Error::StaleLifecycleRequest)
    ));
    world
        .report_lifecycle(f.owner, pause, PluginLifecycleStatus::Ready)
        .unwrap();
    assert_eq!(world.pause().unwrap(), pause);
    world
        .set_component(f.entity, &f.component, value(3))
        .unwrap();
    let resume = world.start().unwrap();
    assert_ne!(resume, start);
    assert!(matches!(
        world.admit_system(&f.system),
        Err(Error::PluginNotReady(_))
    ));
    world
        .report_lifecycle(f.owner, resume, PluginLifecycleStatus::Ready)
        .unwrap();
    assert!(world.admit_system(&f.system).is_ok());
    assert_eq!(
        world.execution_directive(&permit).unwrap(),
        ExecutionDirective::Continue
    );
}

#[test]
fn stop_requests_cancellation_without_erasing_state_and_restart_cannot_revive_old_work() {
    let mut f = Fixture::new();
    let world = f.store.world_mut(f.id).unwrap();
    let start = world.start().unwrap();
    world
        .report_lifecycle(f.owner, start, PluginLifecycleStatus::Ready)
        .unwrap();
    let permit = world.admit_behaviour(&f.behaviour).unwrap();
    world.pause().unwrap();
    let stop = world.stop().unwrap();
    assert_eq!(world.state(), WorldState::Inactive);
    assert_eq!(
        world.execution_directive(&permit).unwrap(),
        ExecutionDirective::CancelRequested
    );
    assert_eq!(
        world.component(f.entity, &f.component).unwrap(),
        Some(&value(1))
    );
    assert_eq!(world.behaviours(f.entity).unwrap().count(), 1);
    assert_eq!(world.services().count(), 1);
    assert_eq!(world.systems().count(), 1);
    assert_eq!(world.resolve_behaviour(&f.behaviour).unwrap(), f.owner);
    assert_eq!(
        world.plugin_lifecycle_status(f.owner).unwrap(),
        &PluginLifecycleStatus::Pending
    );
    assert_eq!(world.stop().unwrap(), stop);
    world
        .report_lifecycle(
            f.owner,
            stop,
            PluginLifecycleStatus::Failed("motor still moving".into()),
        )
        .unwrap();
    assert_eq!(
        world.plugin_lifecycle_status(f.owner).unwrap(),
        &PluginLifecycleStatus::Failed("motor still moving".into())
    );
    let restart = world.start().unwrap();
    assert!(matches!(
        world.admit_behaviour(&f.behaviour),
        Err(Error::PluginNotReady(_))
    ));
    world
        .report_lifecycle(f.owner, restart, PluginLifecycleStatus::Ready)
        .unwrap();
    assert_eq!(
        world.execution_directive(&permit).unwrap(),
        ExecutionDirective::CancelRequested
    );
    let fresh = world.admit_behaviour(&f.behaviour).unwrap();
    assert_eq!(
        world.execution_directive(&fresh).unwrap(),
        ExecutionDirective::Continue
    );
}

#[test]
fn disconnected_plugins_lose_readiness_and_delayed_reports_cannot_affect_replacements() {
    let mut f = Fixture::new();
    let world = f.store.world_mut(f.id).unwrap();
    let request = world.start().unwrap();
    world
        .report_lifecycle(f.owner, request, PluginLifecycleStatus::Ready)
        .unwrap();
    let permit = world.admit_service(&f.service).unwrap();
    world.disconnect_execution(f.owner).unwrap();
    assert_eq!(
        world.execution_directive(&permit).unwrap(),
        ExecutionDirective::Disconnected
    );
    assert_eq!(world.plugin_lifecycle_statuses().count(), 0);
    assert!(matches!(
        world.admit_service(&f.service),
        Err(Error::ImplementationUnavailable(_))
    ));
    let replacement = world.connect_execution().unwrap();
    let executable = world.executable_type(f.service.concrete_type()).unwrap();
    world
        .register_implementation(replacement, &executable)
        .unwrap();
    assert!(matches!(
        world.report_lifecycle(f.owner, request, PluginLifecycleStatus::Ready),
        Err(Error::ExecutionConnectionNotFound(_))
    ));
    world.disconnect_execution(f.owner).unwrap();
    assert!(matches!(
        world.admit_service(&f.service),
        Err(Error::PluginNotReady(_))
    ));
    world
        .report_lifecycle(replacement, request, PluginLifecycleStatus::Ready)
        .unwrap();
    assert_eq!(
        world.admit_service(&f.service).unwrap().connection(),
        replacement
    );
    assert_eq!(
        world.execution_directive(&permit).unwrap(),
        ExecutionDirective::Disconnected
    );
}

#[test]
fn reports_and_permits_are_world_scoped_and_invalid_transitions_leave_state_unchanged() {
    let mut a = Fixture::new();
    let mut b = Fixture::new();
    let b_initial = b.store.world(b.id).unwrap().lifecycle_request();
    let world = a.store.world_mut(a.id).unwrap();
    let initial = world.lifecycle_request();
    assert!(matches!(
        world.pause(),
        Err(Error::InvalidLifecycleTransition { .. })
    ));
    assert_eq!(world.lifecycle_request(), initial);
    let request = world.start().unwrap();
    world
        .report_lifecycle(a.owner, request, PluginLifecycleStatus::Ready)
        .unwrap();
    let permit = world.admit_service(&a.service).unwrap();
    let foreign = b.store.world_mut(b.id).unwrap();
    assert_eq!(foreign.state(), WorldState::Inactive);
    assert!(matches!(
        foreign.report_lifecycle(b.owner, request, PluginLifecycleStatus::Ready),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world.report_lifecycle(b.owner, request, PluginLifecycleStatus::Ready),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        foreign.execution_directive(&permit),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world.admit_service(&b.service),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world.admit_behaviour(&b.behaviour),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world.admit_system(&b.system),
        Err(Error::WorldMismatch { .. })
    ));
    assert_eq!(foreign.lifecycle_request(), b_initial);
}

#[test]
fn failure_reports_are_bounded_and_invalid_reports_preserve_the_previous_status() {
    let mut f = Fixture::new();
    let world = f.store.world_mut(f.id).unwrap();
    let request = world.start().unwrap();
    world
        .report_lifecycle(
            f.owner,
            request,
            PluginLifecycleStatus::Failed("x".repeat(4096)),
        )
        .unwrap();
    assert!(matches!(
        world.admit_service(&f.service),
        Err(Error::PluginNotReady(_))
    ));
    assert!(matches!(
        world.report_lifecycle(
            f.owner,
            request,
            PluginLifecycleStatus::Failed("x".repeat(4097))
        ),
        Err(Error::LifecycleFailureTooLong { limit: 4096 })
    ));
    assert_eq!(
        world.plugin_lifecycle_status(f.owner).unwrap(),
        &PluginLifecycleStatus::Failed("x".repeat(4096))
    );
    world
        .report_lifecycle(f.owner, request, PluginLifecycleStatus::Ready)
        .unwrap();
    assert!(world.admit_service(&f.service).is_ok());
    world
        .report_lifecycle(f.owner, request, PluginLifecycleStatus::Pending)
        .unwrap();
    assert!(matches!(
        world.admit_service(&f.service),
        Err(Error::PluginNotReady(_))
    ));
}

#[test]
fn explicit_state_reconstruction_does_not_restore_execution_permission_or_readiness() {
    let mut source = Fixture::new();
    let source_world = source.store.world_mut(source.id).unwrap();
    let running = source_world.start().unwrap();
    source_world
        .report_lifecycle(source.owner, running, PluginLifecycleStatus::Ready)
        .unwrap();
    assert!(source_world.admit_service(&source.service).is_ok());
    let saved_value = source_world
        .component(source.entity, &source.component)
        .unwrap()
        .unwrap()
        .clone();

    // Reconstruct persistent declarations using the existing local API. This is
    // not a claim that the export/restore feature (#19) already exists.
    let schemas = compile_packages(&[SchemaSource {
        name: "reloaded.framework",
        text: SCHEMA,
    }])
    .unwrap();
    let mut restored = WorldStore::new().unwrap();
    let id = restored.create_world().unwrap();
    let world = restored.world_mut(id).unwrap();
    world.install_packages(&schemas).unwrap();
    let entity = world.create_entity().unwrap();
    let component = world.component_type(&format!("{PREFIX}/counter")).unwrap();
    world
        .set_component(entity, &component, saved_value)
        .unwrap();
    let service = world
        .declare_service(source.service.concrete_type())
        .unwrap();
    assert_eq!(world.state(), WorldState::Inactive);
    assert_eq!(world.plugin_lifecycle_statuses().count(), 0);
    assert_eq!(
        world.service_status(&service).unwrap(),
        InstanceStatus::Unavailable
    );
    assert_eq!(
        world.component(entity, &component).unwrap(),
        Some(&value(1))
    );
    let owner = world.connect_execution().unwrap();
    let executable = world.executable_type(service.concrete_type()).unwrap();
    world.register_implementation(owner, &executable).unwrap();
    assert!(matches!(
        world.admit_service(&service),
        Err(Error::WorldExecutionDisabled(_))
    ));
    let request = world.start().unwrap();
    assert!(matches!(
        world.report_lifecycle(owner, running, PluginLifecycleStatus::Ready),
        Err(Error::WorldMismatch { .. })
    ));
    assert!(matches!(
        world.admit_service(&service),
        Err(Error::PluginNotReady(_))
    ));
    world
        .report_lifecycle(owner, request, PluginLifecycleStatus::Ready)
        .unwrap();
    assert!(world.admit_service(&service).is_ok());
}

#[test]
fn uncooperative_work_can_continue_after_stop_without_being_reported_as_quiescent() {
    use std::sync::{RwLock, mpsc};
    let mut f = Fixture::new();
    let world = f.store.world_mut(f.id).unwrap();
    let request = world.start().unwrap();
    world
        .report_lifecycle(f.owner, request, PluginLifecycleStatus::Ready)
        .unwrap();
    let permit = world.admit_system(&f.system).unwrap();
    let store = RwLock::new(f.store);
    let (stopped, stop_received) = mpsc::channel();
    let (continued, continuation) = mpsc::channel();
    std::thread::scope(|scope| {
        let shared_store = &store;
        scope.spawn(move || {
            stop_received.recv().unwrap();
            let directive = shared_store
                .read()
                .unwrap()
                .world(f.id)
                .unwrap()
                .execution_directive(&permit)
                .unwrap();
            assert_eq!(directive, ExecutionDirective::CancelRequested);
            // Deliberately ignore cancellation, simulating a non-cooperating plugin.
            continued.send("still running").unwrap();
        });
        store
            .write()
            .unwrap()
            .world_mut(f.id)
            .unwrap()
            .stop()
            .unwrap();
        stopped.send(()).unwrap();
        assert_eq!(continuation.recv().unwrap(), "still running");
        let read = store.read().unwrap();
        let world = read.world(f.id).unwrap();
        assert_eq!(world.state(), WorldState::Inactive);
        assert_eq!(
            world.plugin_lifecycle_status(f.owner).unwrap(),
            &PluginLifecycleStatus::Pending
        );
        assert!(matches!(
            world.admit_system(&f.system),
            Err(Error::WorldExecutionDisabled(_))
        ));
    });
}
