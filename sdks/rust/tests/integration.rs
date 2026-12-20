#![allow(dead_code)]
#[path = "support/runtime.rs"]
mod runtime;
mod runtime_contract;
#[rustfmt::skip]
#[path = "fixtures/generated/lib.rs"]
pub mod schema;
#[path = "../examples/standard_geometry.rs"]
mod standard_geometry;
#[path = "../examples/standard_names.rs"]
mod standard_names;
use framework_sdk::{CallContext, Result, SdkHost, SdkValue};
struct Implementation;
impl schema::base::Calls<SdkHost, CallContext> for Implementation {
    async fn read(context: CallContext) -> Result<u64> {
        if let Some(entity) = context.entity {
            Ok(context
                .world
                .get::<schema::counter::Value>(entity)
                .await?
                .value
                .ok_or(framework_sdk::Error::Value)?
                .value)
        } else {
            Ok(42)
        }
    }
    async fn echo(_: CallContext, data: Vec<u8>) -> Result<Vec<u8>> {
        Ok(data)
    }
    async fn domain(_: CallContext) -> Result<std::result::Result<u64, String>> {
        Ok(Err("domain".into()))
    }
    async fn nested(context: CallContext) -> Result<u64> {
        let client = schema::worker::Client::new(
            context
                .world
                .callable(schema::worker::Type::TYPE_ID, None)?,
        )?;
        Ok(client.read().await?.wait().await?.value)
    }
    async fn wait(mut context: CallContext) -> Result<u64> {
        context.cancellation.cancelled().await;
        Err(framework_sdk::Error::Closed)
    }
    async fn input(context: CallContext, data: framework_sdk::StreamId<u64>) -> Result<u64> {
        let scope = context.streams.ok_or(framework_sdk::Error::Value)?;
        let mut receiver = scope
            .receiver(data.id)
            .await
            .map_err(|_| framework_sdk::Error::Value)?;
        let mut sum = 0;
        while let Some(bytes) = receiver
            .recv()
            .await
            .map_err(|_| framework_sdk::Error::Value)?
        {
            sum += context.world.decode_value::<u64>(&bytes)?;
        }
        Ok(sum)
    }
    async fn output(context: CallContext) -> Result<framework_sdk::StreamId<u64>> {
        let id = framework_sdk::StreamId::new(1)?;
        let scope = context.streams.ok_or(framework_sdk::Error::Value)?;
        let world = context.world.clone();
        tokio::spawn(async move {
            let mut sender = scope.sender(1).await.unwrap();
            sender
                .send(world.encode_value(&9u64).unwrap())
                .await
                .unwrap();
            sender.close().await.unwrap();
        });
        Ok(id)
    }
}
impl schema::sensor::Calls<SdkHost, CallContext> for Implementation {}
impl schema::device::Implementation<SdkHost> for Implementation {
    async fn direct(context: CallContext, value: u64) -> Result<u64> {
        context.entity()?;
        Ok(value + 1)
    }
}
impl schema::worker::Implementation<SdkHost> for Implementation {}
#[test]
fn generated_values_preserve_nominality_and_special_values() {
    let point = schema::point::Point {
        x: f64::INFINITY,
        y: 2.0,
    };
    assert_eq!(
        schema::point::Point::from_value(point.to_value()).unwrap(),
        point
    );
}

#[tokio::test]
async fn bound_plugin_runs_service_and_behaviour_across_lifecycle_changes() {
    use framework_sdk::{LifecycleAction, PluginConfig, serve_plugin};
    let fixture = Fixture::new().await;
    let (controller, _events) = fixture.client().await;
    let world = controller.world(1).await.unwrap();
    let entity = world.create_entity().await.unwrap();
    world
        .attach(entity, schema::device::Type::TYPE_ID)
        .await
        .unwrap();
    world
        .declare_service(schema::worker::Type::TYPE_ID)
        .await
        .unwrap();
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let config = PluginConfig {
        url: fixture.url.clone(),
        credential: TOKEN.into(),
        world: 1,
        capabilities: CAPS.to_vec(),
        peer: framework_sdk::PeerConfig {
            max_message_bytes: 16384,
            ..Default::default()
        },
    };
    let task = tokio::spawn(async move {
        serve_plugin(
            config,
            &[
                schema::device::bind::<Implementation>(),
                schema::worker::bind::<Implementation>(),
            ],
            async { shutdown.await.map_err(|_| framework_sdk::Error::Closed) },
        )
        .await
    });
    let worker = schema::worker::Client::for_service(&world).unwrap();
    let device = schema::device::Client::for_entity(&world, entity).unwrap();
    for _ in 0..2 {
        world.lifecycle(LifecycleAction::Start).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let result = async { worker.read().await?.wait().await }.await;
                match result {
                    Ok(value) => {
                        assert_eq!(value.value, 42);
                        break;
                    }
                    Err(framework_sdk::Error::Remote { code, .. })
                        if code == "plugin_not_ready"
                            || code == "implementation_unavailable"
                            || code == "no_implementation" =>
                    {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                    Err(error) => panic!("unexpected invocation failure: {error:?}"),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            device.direct(9).await.unwrap().wait().await.unwrap().value,
            10
        );
        world.lifecycle(LifecycleAction::Stop).await.unwrap();
    }
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
    controller.close().await;
}

#[tokio::test]
async fn local_contracts_support_execute_and_invoke_without_read() {
    use framework_sdk::{Capability, Diagnostic, LifecycleAction, WorldState};
    let fixture = Fixture::new().await;
    let (controller, _events) = fixture.client().await;
    let world = controller.world(1).await.unwrap();
    world
        .declare_service(schema::worker::Type::TYPE_ID)
        .await
        .unwrap();
    let (plugin, mut events) = framework_sdk::Client::connect(
        &fixture.url,
        TOKEN,
        &[Capability::Execute],
        Default::default(),
    )
    .await
    .unwrap();
    assert!(matches!(
        plugin.world(1).await,
        Err(framework_sdk::Error::Remote { .. })
    ));
    let local = plugin.world_with_schemas(1, schema::SCHEMA_ROWS).unwrap();
    let _registration = schema::worker::register::<Implementation>(&local)
        .await
        .unwrap();
    assert_eq!(
        local.cached_lifecycle().unwrap().unwrap().state,
        WorldState::Inactive
    );
    world.lifecycle(LifecycleAction::Start).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(Diagnostic::Notification(n)) = events.recv().await {
                if n.frame.operation == framework_sdk::protocol::op::LIFECYCLE_CHANGED {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        local.cached_lifecycle().unwrap().unwrap().state,
        WorldState::Running
    );
    local.ready().await.unwrap();
    let (caller, _events) = framework_sdk::Client::connect(
        &fixture.url,
        TOKEN,
        &[Capability::Invoke],
        Default::default(),
    )
    .await
    .unwrap();
    let remote = caller.world_with_schemas(1, schema::SCHEMA_ROWS).unwrap();
    let client = schema::worker::Client::new(
        remote
            .callable(schema::worker::Type::TYPE_ID, None)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(client.read().await.unwrap().wait().await.unwrap().value, 42);
    // Same nominal IDs with a different package fingerprint must fail on the server.
    let (stale, _events) = framework_sdk::Client::connect(
        &fixture.url,
        TOKEN,
        &[Capability::Execute, Capability::Invoke],
        Default::default(),
    )
    .await
    .unwrap();
    let bundle: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/stale.json")).unwrap();
    let canonical: Vec<_> = bundle["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| serde_json::to_vec(&p["schema"]).unwrap())
        .collect();
    let rows: Vec<_> = bundle["packages"]
        .as_array()
        .unwrap()
        .iter()
        .zip(&canonical)
        .map(|(p, bytes)| framework_sdk::SchemaRow {
            package: p["schema"]["package"].as_str().unwrap(),
            fingerprint: p["fingerprint"].as_str().unwrap(),
            canonical: bytes,
        })
        .collect();
    let stale_world = stale.world_with_schemas(1, &rows).unwrap();
    assert!(
        matches!(stale_world.register(schema::worker::Type::TYPE_ID, |_,_,_| async { Ok(framework_sdk::Value::U64(0)) }).await,
        Err(framework_sdk::Error::Remote { code, .. }) if code == "fingerprint_mismatch")
    );
    assert!(
        matches!(stale_world.callable(schema::worker::Type::TYPE_ID, None).unwrap().call(
        "read", framework_sdk::Value::Tuple(vec![]), std::time::Duration::from_secs(5)).await,
        Err(framework_sdk::Error::Remote { code, .. }) if code == "fingerprint_mismatch")
    );
    stale.close().await;
    caller.close().await;
    plugin.close().await;
    controller.close().await;
}

struct Fixture {
    runtime: runtime::Runtime,
    url: String,
}
const TOKEN: &str = "native-sdk-test-credential-not-a-secret-000001";
const CAPS: &[framework_sdk::Capability] = &[
    framework_sdk::Capability::Read,
    framework_sdk::Capability::Write,
    framework_sdk::Capability::Invoke,
    framework_sdk::Capability::Execute,
    framework_sdk::Capability::Lifecycle,
    framework_sdk::Capability::InstallSchema,
];
impl Fixture {
    async fn new() -> Self {
        Self::with_schema(include_str!("fixtures/sdk.framework")).await
    }
    async fn with_schema(source: &str) -> Self {
        Self::with_schemas(&[source]).await
    }
    async fn with_schemas(sources: &[&str]) -> Self {
        let runtime = runtime::Runtime::start(
            sources,
            1,
            vec![runtime::grant(TOKEN, "native", &[1], CAPS)],
            serde_json::json!({"max_message_bytes":16384}),
        )
        .await
        .unwrap();
        let url = runtime.url.clone();
        Self { runtime, url }
    }
    async fn client(
        &self,
    ) -> (
        framework_sdk::Client,
        tokio::sync::mpsc::Receiver<framework_sdk::Diagnostic>,
    ) {
        framework_sdk::Client::connect(
            &self.url,
            TOKEN,
            CAPS,
            framework_sdk::PeerConfig {
                max_message_bytes: 16384,
                ..Default::default()
            },
        )
        .await
        .unwrap()
    }
}

struct StatefulDevice(u64);
impl schema::device::InstanceImplementation for StatefulDevice {
    async fn read(&self, _: CallContext) -> Result<u64> {
        Ok(self.0)
    }
    async fn direct(&self, _: CallContext, value: u64) -> Result<u64> {
        Ok(self.0 + value)
    }
    async fn echo(&self, _: CallContext, data: Vec<u8>) -> Result<Vec<u8>> {
        Ok(data)
    }
    async fn domain(&self, _: CallContext) -> Result<std::result::Result<u64, String>> {
        Ok(Ok(self.0))
    }
    async fn nested(&self, _: CallContext) -> Result<u64> {
        Ok(self.0)
    }
    async fn wait(&self, _: CallContext) -> Result<u64> {
        Ok(self.0)
    }
    async fn input(&self, _: CallContext, _: framework_sdk::StreamId<u64>) -> Result<u64> {
        Err(framework_sdk::Error::Value)
    }
    async fn output(&self, _: CallContext) -> Result<framework_sdk::StreamId<u64>> {
        Err(framework_sdk::Error::Value)
    }
}

#[tokio::test]
async fn imperative_plugin_startup_installs_and_dispatches_instances() {
    use framework_sdk::{LifecycleAction, PluginClient};
    let fixture = Fixture::with_schemas(&[]).await;
    let plugin = PluginClient::connect(&fixture.url, TOKEN, CAPS, Default::default())
        .await
        .unwrap();
    let world = plugin.world(1).await.unwrap();
    world.ensure_schema(schema::SCHEMA_SOURCES).await.unwrap();
    let first = world
        .get_or_create_entity("test:rust/a", None)
        .await
        .unwrap();
    let same = world
        .get_or_create_entity("test:rust/a", None)
        .await
        .unwrap();
    assert_eq!(first.handle(), same.handle());
    let second = world
        .get_or_create_entity("test:rust/b", None)
        .await
        .unwrap();
    first
        .attach_behaviour(schema::device::bind_instance(StatefulDevice(11)))
        .await
        .unwrap();
    second
        .attach_behaviour(schema::device::bind_instance(StatefulDevice(22)))
        .await
        .unwrap();
    let (host, _events) = fixture.client().await;
    let host_world = host.world(1).await.unwrap();
    host_world.lifecycle(LifecycleAction::Start).await.unwrap();
    let (stop, cancelled) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(
        plugin.run(async { cancelled.await.map_err(|_| framework_sdk::Error::Closed) }),
    );
    let first_call = schema::device::Client::for_entity(
        &host_world,
        host_world.entity(first.handle().id().to_u64()).unwrap(),
    )
    .unwrap();
    let second_call = schema::device::Client::for_entity(
        &host_world,
        host_world.entity(second.handle().id().to_u64()).unwrap(),
    )
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match first_call.read().await.unwrap().wait().await {
                Ok(result) => {
                    assert_eq!(result.value, 11);
                    break;
                }
                Err(framework_sdk::Error::Remote { code, .. }) if code == "plugin_not_ready" => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await
                }
                Err(error) => panic!("{error}"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        second_call
            .read()
            .await
            .unwrap()
            .wait()
            .await
            .unwrap()
            .value,
        22
    );
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(
        host_world
            .get_or_create_entity("test:rust/a", None)
            .await
            .unwrap()
            .id(),
        first.handle().id()
    );
    host.close().await;
}

#[tokio::test]
async fn standalone_runtime_restart_retains_values_but_fences_prior_client_contexts() {
    let mut fixture = Fixture::new().await;
    let (client, _events) = fixture.client().await;
    let world = client.world(1).await.unwrap();
    let entity = world.create_entity().await.unwrap();
    world
        .set(entity, &schema::counter::Value { value: 147 })
        .await
        .unwrap();
    world
        .lifecycle(framework_sdk::LifecycleAction::Start)
        .await
        .unwrap();
    let session = client.session_id().to_vec();
    fixture.runtime.restart().await.unwrap();
    fixture.url = fixture.runtime.url.clone();
    assert!(world.get::<schema::counter::Value>(entity).await.is_err());
    let (fresh, _events) = fixture.client().await;
    assert_ne!(fresh.session_id(), session);
    let recovered = fresh.world(1).await.unwrap();
    assert_eq!(
        recovered
            .lifecycle(framework_sdk::LifecycleAction::Inspect)
            .await
            .unwrap()
            .state,
        framework_sdk::WorldState::Inactive
    );
    assert!(matches!(
        recovered.get::<schema::counter::Value>(entity).await,
        Err(framework_sdk::Error::Context)
    ));
    let rebound = recovered.entity(entity.id().to_u64()).unwrap();
    assert_eq!(
        recovered
            .get::<schema::counter::Value>(rebound)
            .await
            .unwrap()
            .value
            .unwrap()
            .value,
        147
    );
    fresh.close().await;
    client.close().await;
}
#[tokio::test]
async fn generated_and_dynamic_components_queries_stateless_nested_and_large_calls() {
    let fixture = Fixture::new().await;
    let (owner, _owner_events) = fixture.client().await;
    let world = owner.world(1).await.unwrap();
    assert_eq!(world.reflection().unwrap().len(), 1);
    let entity = world.create_entity().await.unwrap();
    world
        .set(entity, &schema::counter::Value { value: 7 })
        .await
        .unwrap();
    let read = world.get::<schema::counter::Value>(entity).await.unwrap();
    world
        .compare_set(entity, &schema::counter::Value { value: 8 }, &read.revision)
        .await
        .unwrap();
    assert!(
        matches!(world.compare_set(entity,&schema::counter::Value{value:9},&read.revision).await,Err(framework_sdk::Error::Remote{code,..})if code=="revision_conflict")
    );
    world
        .attach(entity, schema::device::Type::TYPE_ID)
        .await
        .unwrap();
    world
        .declare_service(schema::worker::Type::TYPE_ID)
        .await
        .unwrap();
    let _device = schema::device::register::<Implementation>(&world)
        .await
        .unwrap();
    let _worker = schema::worker::register::<Implementation>(&world)
        .await
        .unwrap();
    world
        .lifecycle(framework_sdk::LifecycleAction::Start)
        .await
        .unwrap();
    world.ready().await.unwrap();
    let (caller, _events) = fixture.client().await;
    let remote = caller.world(1).await.unwrap();
    assert!(remote.get::<schema::counter::Value>(entity).await.is_err());
    let entity = remote.entity(entity.id().to_u64()).unwrap();
    let client = schema::sensor::Client::new(
        remote
            .callable(schema::device::Type::TYPE_ID, Some(entity))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(client.read().await.unwrap().wait().await.unwrap().value, 8);
    let concrete = schema::device::Client::new(client.target.clone()).unwrap();
    assert_eq!(
        concrete
            .direct(8)
            .await
            .unwrap()
            .wait()
            .await
            .unwrap()
            .value,
        9
    );
    remote
        .set(
            entity,
            &schema::callables::Value::<SdkHost> {
                device: framework_sdk::binding::BehaviourRef::new(
                    remote
                        .behaviour_address(entity, schema::device::Type::TYPE_ID)
                        .unwrap(),
                ),
                worker: framework_sdk::binding::ServiceRef::new(
                    remote
                        .service_address(schema::worker::Type::TYPE_ID)
                        .unwrap(),
                ),
            },
        )
        .await
        .unwrap();
    let references = remote
        .get::<schema::callables::Value<SdkHost>>(entity)
        .await
        .unwrap()
        .value
        .unwrap();
    assert_eq!(references.device.address().entity(), entity);
    assert_eq!(
        client.nested().await.unwrap().wait().await.unwrap().value,
        42
    );
    assert_eq!(
        client.domain().await.unwrap().wait().await.unwrap().value,
        Err("domain".into())
    );
    let data = vec![0x5a; 2 * 1024 * 1024];
    assert_eq!(
        client
            .echo(data.clone())
            .await
            .unwrap()
            .wait()
            .await
            .unwrap()
            .value,
        data
    );
    let rows = remote
        .query_components::<schema::counter::Value>(Default::default())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, entity);
    assert_eq!(rows[0].1.as_ref().unwrap().value, 8);
    let query = framework_sdk::Query {
        project: vec![
            remote
                .component_type_dynamic(schema::counter::Value::TYPE_ID)
                .unwrap(),
        ],
        ..Default::default()
    };
    let rows = remote.query(&query).await.unwrap();
    assert_eq!(
        rows[0].components[0],
        Some(framework_sdk::Value::Record(
            [("value".into(), framework_sdk::Value::U64(8))].into()
        ))
    );
    caller.close().await;
    owner.close().await;
}
#[tokio::test]
async fn cancellation_stream_credit_and_reconnect_never_replay_or_accept_old_handles() {
    let fixture = Fixture::new().await;
    let (owner, _events) = fixture.client().await;
    let world = owner.world(1).await.unwrap();
    let entity = world.create_entity().await.unwrap();
    world
        .set(entity, &schema::counter::Value { value: 5 })
        .await
        .unwrap();
    world
        .attach(entity, schema::device::Type::TYPE_ID)
        .await
        .unwrap();
    let _registration = schema::device::register::<Implementation>(&world)
        .await
        .unwrap();
    world
        .lifecycle(framework_sdk::LifecycleAction::Start)
        .await
        .unwrap();
    world.ready().await.unwrap();
    let (caller, _events) = fixture.client().await;
    let remote = caller.world(1).await.unwrap();
    let address = remote.entity(entity.id().to_u64()).unwrap();
    let client = schema::device::Client::new(
        remote
            .callable(schema::device::Type::TYPE_ID, Some(address))
            .unwrap(),
    )
    .unwrap();
    let wait = client.wait().await.unwrap();
    wait.cancel().await.unwrap();
    assert!(
        matches!(wait.wait().await,Err(framework_sdk::Error::Remote{code,..})if code=="cancelled")
    );
    let mut input = client
        .input(framework_sdk::StreamId::new(1).unwrap())
        .await
        .unwrap();
    let scope = input.streams().await.unwrap().unwrap();
    let mut sender = scope.sender(1).await.unwrap();
    sender
        .send(remote.encode_value(&3u64).unwrap())
        .await
        .unwrap();
    sender
        .send(remote.encode_value(&4u64).unwrap())
        .await
        .unwrap();
    sender.close().await.unwrap();
    assert_eq!(input.wait().await.unwrap().value, 7);
    let output = client.output().await.unwrap().wait().await.unwrap();
    let mut receiver = output
        .streams
        .unwrap()
        .receiver(output.value.id)
        .await
        .unwrap();
    let bytes = receiver.recv().await.unwrap().unwrap();
    assert_eq!(remote.decode_value::<u64>(&bytes).unwrap(), 9);
    assert!(receiver.recv().await.unwrap().is_none());
    let session = caller.session_id().to_vec();
    caller.close().await;
    let (reconnected, _events) = fixture.client().await;
    assert_ne!(session, reconnected.session_id());
    let fresh = reconnected.world(1).await.unwrap();
    assert!(fresh.get::<schema::counter::Value>(address).await.is_err());
    let rebound = fresh.entity(address.id().to_u64()).unwrap();
    assert_eq!(
        fresh
            .get::<schema::counter::Value>(rebound)
            .await
            .unwrap()
            .value
            .unwrap()
            .value,
        5
    );
    owner.close().await;
    assert!(client.read().await.is_err());
    reconnected.close().await;
}
const GEOMETRY_SOURCES: &[&str] = &[
    include_str!("fixtures/standard/units.framework"),
    include_str!("fixtures/standard/geometry.framework"),
    include_str!("fixtures/spatial-reading.framework"),
];

#[test]
fn standard_geometry_rotation_vector_uses_radians_and_right_handed_axes() {
    use standard_geometry::{
        Millimetres as Mm, Position3, Radians as Rad, RotationVector3, rotate_position,
    };
    let point = |x, y, z| Position3 {
        x: Mm(x),
        y: Mm(y),
        z: Mm(z),
    };
    let rotation = |x, y, z| RotationVector3 {
        x: Rad(x),
        y: Rad(y),
        z: Rad(z),
    };
    let near = |value: &Position3, expected: [f64; 3]| {
        for (actual, expected) in [value.x.0, value.y.0, value.z.0].into_iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-10, "{actual} != {expected}");
        }
    };
    let angle = std::f64::consts::FRAC_PI_2;
    near(
        &rotate_position(&point(100.0, 0.0, 0.0), &rotation(0.0, 0.0, angle)).unwrap(),
        [0.0, 100.0, 0.0],
    );
    near(
        &rotate_position(&point(0.0, 100.0, 0.0), &rotation(angle, 0.0, 0.0)).unwrap(),
        [0.0, 0.0, 100.0],
    );
    near(
        &rotate_position(&point(100.0, 0.0, 0.0), &rotation(0.0, 0.0, -angle)).unwrap(),
        [0.0, -100.0, 0.0],
    );
    let root2 = std::f64::consts::SQRT_2;
    near(
        &rotate_position(
            &point(0.0, 0.0, 100.0),
            &rotation(angle / root2, angle / root2, 0.0),
        )
        .unwrap(),
        [100.0 / root2, -100.0 / root2, 0.0],
    );
    let original = point(-123.0, 2.5, 0.125);
    assert_eq!(
        rotate_position(&original, &rotation(0.0, 0.0, 0.0)).unwrap(),
        original
    );
    assert!(rotate_position(&point(f64::NAN, 0.0, 0.0), &rotation(0.0, 0.0, 0.0)).is_err());
    assert!(rotate_position(&point(1.0, 0.0, 0.0), &rotation(f64::INFINITY, 0.0, 0.0)).is_err());
    assert!(rotate_position(&point(1.0, 0.0, 0.0), &rotation(f64::MAX, f64::MAX, 0.0)).is_err());
}

#[tokio::test]
async fn standard_geometry_values_round_trip_with_nominal_units_and_world_isolation() {
    use standard_geometry::bindings::examples_spatial_v1_0_0::sample::Value as Sample;
    use standard_geometry::{Millimetres as Mm, Position3, Radians as Rad, RotationVector3};
    let first = Fixture::with_schemas(GEOMETRY_SOURCES).await;
    let second = Fixture::with_schemas(GEOMETRY_SOURCES).await;
    let (a, _a_events) = first.client().await;
    let (b, _b_events) = second.client().await;
    let world = a.world(1).await.unwrap();
    let other = b.world(1).await.unwrap();
    let entity = world.create_entity().await.unwrap();
    let foreign = other.create_entity().await.unwrap();
    assert_eq!(entity.id(), foreign.id());
    let sample = Sample {
        frame: "application-selected-frame".into(),
        position: Position3 {
            x: Mm(125.5),
            y: Mm(-250.0),
            z: Mm(0.0),
        },
        rotation: RotationVector3 {
            x: Rad(0.0),
            y: Rad(0.0),
            z: Rad(std::f64::consts::FRAC_PI_2),
        },
    };
    world.set(entity, &sample).await.unwrap();
    assert_eq!(
        world.get::<Sample>(entity).await.unwrap().value,
        Some(sample.clone())
    );
    assert!(other.get::<Sample>(foreign).await.unwrap().value.is_none());
    assert!(matches!(
        other.set(entity, &sample).await,
        Err(framework_sdk::Error::Context)
    ));
    let mut malformed = sample.to_value();
    let framework_sdk::Value::Record(fields) = &mut malformed else {
        panic!("expected component record")
    };
    let framework_sdk::Value::Named { value, .. } = fields.get_mut("position").unwrap() else {
        panic!("expected nominal position")
    };
    let framework_sdk::Value::Record(position) = value.as_mut() else {
        panic!("expected position record")
    };
    position.insert(
        "x".into(),
        framework_sdk::Value::named(Rad::TYPE_ID, framework_sdk::Value::F64(125.5)),
    );
    assert!(matches!(
        world
            .set_dynamic(entity, Sample::TYPE_ID, &malformed, None)
            .await,
        Err(framework_sdk::Error::Encoding(_))
    ));
    assert_eq!(
        world.get::<Sample>(entity).await.unwrap().value,
        Some(sample)
    );
    a.close().await;
    b.close().await;
}

#[tokio::test]
async fn standard_names_are_optional_editable_labels_with_world_local_state() {
    use standard_names::{Name, create_named};
    let source = include_str!("fixtures/standard/names.framework");
    let first = Fixture::with_schema(source).await;
    let second = Fixture::with_schema(source).await;
    let (a, _a_events) = first.client().await;
    let (b, _b_events) = second.client().await;
    let world = a.world(1).await.unwrap();
    let other = b.world(1).await.unwrap();
    let text = "工具 <img src=x>";
    let entity = create_named(&world, text.into()).await.unwrap();
    let foreign = create_named(&other, "Other world".into()).await.unwrap();
    assert_eq!(entity.id(), foreign.id());
    let duplicate = create_named(&world, text.into()).await.unwrap();
    assert_ne!(entity.id(), duplicate.id());
    let unnamed = world.create_entity().await.unwrap();
    assert!(world.get::<Name>(unnamed).await.unwrap().value.is_none());
    let original = world.get::<Name>(entity).await.unwrap();
    assert_eq!(original.value.unwrap().value, text);
    world
        .compare_set(
            entity,
            &Name {
                value: "Renamed".into(),
            },
            &original.revision,
        )
        .await
        .unwrap();
    assert_eq!(
        world
            .get::<Name>(entity)
            .await
            .unwrap()
            .value
            .unwrap()
            .value,
        "Renamed"
    );
    assert_eq!(
        world
            .get::<Name>(duplicate)
            .await
            .unwrap()
            .value
            .unwrap()
            .value,
        text
    );
    assert!(matches!(
        world
            .set(
                foreign,
                &Name {
                    value: "Wrong world".into()
                }
            )
            .await,
        Err(framework_sdk::Error::Context)
    ));
    assert_eq!(
        other
            .get::<Name>(foreign)
            .await
            .unwrap()
            .value
            .unwrap()
            .value,
        "Other world"
    );
    world
        .set(
            entity,
            &Name {
                value: String::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        world
            .get::<Name>(entity)
            .await
            .unwrap()
            .value
            .unwrap()
            .value,
        ""
    );
    assert!(world.remove::<Name>(entity, None).await.unwrap());
    assert!(world.get::<Name>(entity).await.unwrap().value.is_none());
    assert!(!world.remove::<Name>(entity, None).await.unwrap());
    let invalid = framework_sdk::Value::Record(std::collections::BTreeMap::from([(
        "value".into(),
        framework_sdk::Value::U64(7),
    )]));
    assert!(matches!(
        world
            .set_dynamic(entity, Name::TYPE_ID, &invalid, None)
            .await,
        Err(framework_sdk::Error::Encoding(_))
    ));
    assert!(world.get::<Name>(entity).await.unwrap().value.is_none());
    a.close().await;
    b.close().await;
}

#[tokio::test]
async fn standard_name_package_is_installed_explicitly_not_intrinsic_to_entities() {
    let fixture = Fixture::new().await;
    let (client, _events) = fixture.client().await;
    let world = client.world(1).await.unwrap();
    let entity = world.create_entity().await.unwrap();
    assert!(matches!(
        world.get::<standard_names::Name>(entity).await,
        Err(framework_sdk::Error::Schema(_))
    ));
    assert!(matches!(
        standard_names::create_named(&world, "Missing package".into()).await,
        Err(framework_sdk::Error::Schema(_))
    ));
    client.close().await;
}

#[tokio::test]
async fn shared_value_vectors_round_trip_through_remote_schema_reflection() {
    let source = include_str!("fixtures/encoding/values.framework");
    let fixture = Fixture::with_schema(source).await;
    let (client, _events) = fixture.client().await;
    let world = client.world(1).await.unwrap();
    let reflection = world.reflection().unwrap();
    let declaration = reflection[0]
        .schema()
        .declarations
        .iter()
        .find(|d| d.name == "vectors")
        .unwrap();
    let vectors: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/vectors.json")).unwrap();
    let vectors = vectors["vectors"].as_array().unwrap();
    assert_eq!(vectors.len(), 58);
    for vector in vectors {
        let field = vector["field"].as_str().unwrap();
        let member = declaration
            .members
            .iter()
            .find(|m| m.name == field)
            .unwrap();
        let framework_sdk::schema::MemberKind::Field { value: ty } = &member.definition else {
            panic!("field expected")
        };
        let hex = vector["hex"].as_str().unwrap();
        let bytes: Vec<_> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let value = world.decode_dynamic(ty, &bytes).unwrap();
        assert_eq!(
            world.encode_dynamic(ty, &value).unwrap(),
            bytes,
            "{}",
            vector["name"]
        );
    }
    client.close().await;
}
#[tokio::test]
async fn reflection_strips_comments_and_generated_named_types_verify_fingerprints() {
    let source = format!(
        "// private-comment-must-not-leak\n{}",
        include_str!("fixtures/sdk.framework")
    );
    let fixture = Fixture::with_schema(&source).await;
    let (client, _events) = fixture.client().await;
    let world = client.world(1).await.unwrap();
    assert!(
        !world.reflection().unwrap()[0]
            .canonical_bytes()
            .windows(b"private-comment".len())
            .any(|w| w == b"private-comment")
    );
    let point = schema::point::Point {
        x: f64::NEG_INFINITY,
        y: -0.0,
    };
    let encoded = world.encode_value(&point).unwrap();
    assert_eq!(
        world
            .decode_value::<schema::point::Point>(&encoded)
            .unwrap(),
        point
    );
    assert!(matches!(
        world.check_type(schema::counter::Value::TYPE_ID, "wrong"),
        Err(framework_sdk::Error::Schema(_))
    ));
    client.close().await;
}
async fn notification(
    events: &mut tokio::sync::mpsc::Receiver<framework_sdk::Diagnostic>,
    operation: u16,
) -> framework_sdk::Notification {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let framework_sdk::Diagnostic::Notification(frame) = events.recv().await.unwrap() {
                if frame.frame.operation == operation {
                    return frame;
                }
            }
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn typed_events_query_notifications_and_subscription_ids_are_session_fenced() {
    let fixture = Fixture::new().await;
    let (owner, _owner_events) = fixture.client().await;
    let world = owner.world(1).await.unwrap();
    let entity = world.create_entity().await.unwrap();
    world
        .set(entity, &schema::counter::Value { value: 1 })
        .await
        .unwrap();
    world
        .attach(entity, schema::device::Type::TYPE_ID)
        .await
        .unwrap();
    let _registration = schema::device::register::<Implementation>(&world)
        .await
        .unwrap();
    world
        .lifecycle(framework_sdk::LifecycleAction::Start)
        .await
        .unwrap();
    world.ready().await.unwrap();
    let (caller, mut events) = fixture.client().await;
    let remote = caller.world(1).await.unwrap();
    let remote_entity = remote.entity(entity.id().to_u64()).unwrap();
    let target = remote
        .callable(schema::device::Type::TYPE_ID, Some(remote_entity))
        .unwrap();
    let mut subscription = target
        .subscribe::<schema::base::events::Changed>()
        .await
        .unwrap();
    let publisher = world
        .callable(schema::device::Type::TYPE_ID, Some(entity))
        .unwrap();
    publisher
        .publish::<schema::base::events::Changed>(&77)
        .await
        .unwrap();
    let frame = notification(&mut events, framework_sdk::protocol::op::APPLICATION_EVENT).await;
    assert_eq!(subscription.decode(&frame).unwrap(), Some(77));
    assert!(
        target
            .publish::<schema::base::events::Changed>(&1)
            .await
            .is_err()
    );
    subscription.unsubscribe().await.unwrap();
    let query = framework_sdk::Query {
        project: vec![remote.component_type::<schema::counter::Value>().unwrap()],
        ..Default::default()
    };
    let (id, rows) = remote.subscribe_query(&query).await.unwrap();
    assert_eq!(rows.len(), 1);
    let revision = remote
        .get::<schema::counter::Value>(remote_entity)
        .await
        .unwrap()
        .revision;
    world
        .set(entity, &schema::counter::Value { value: 2 })
        .await
        .unwrap();
    let old = notification(&mut events, framework_sdk::protocol::op::QUERY_CHANGED).await;
    let value = remote
        .decode_notification(&old, &framework_sdk::protocol::query_changed_type())
        .unwrap();
    assert_eq!(
        framework_sdk::values::elements(value).unwrap()[0],
        framework_sdk::Value::U64(id.raw())
    );
    caller.close().await;
    let (fresh, _events) = fixture.client().await;
    let fresh_world = fresh.world(1).await.unwrap();
    assert!(matches!(
        fresh_world.unsubscribe(&id).await,
        Err(framework_sdk::Error::Context)
    ));
    assert!(matches!(
        fresh_world.decode_notification(&old, &framework_sdk::protocol::query_changed_type()),
        Err(framework_sdk::Error::Context)
    ));
    let entity = fresh_world.entity(remote_entity.id().to_u64()).unwrap();
    assert!(matches!(
        fresh_world
            .compare_set(entity, &schema::counter::Value { value: 3 }, &revision)
            .await,
        Err(framework_sdk::Error::Context)
    ));
    fresh.close().await;
    owner.close().await;
}
#[tokio::test]
async fn unregister_keeps_admitted_handler_and_replacement_uses_fresh_session() {
    let fixture = Fixture::new().await;
    let (owner, _events) = fixture.client().await;
    let world = owner.world(1).await.unwrap();
    let entity = world.create_entity().await.unwrap();
    world
        .attach(entity, schema::device::Type::TYPE_ID)
        .await
        .unwrap();
    let started = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let signal = started.clone();
    let gate = release.clone();
    let registration = world
        .register(schema::device::Type::TYPE_ID, move |_, _, _| {
            let signal = signal.clone();
            let gate = gate.clone();
            async move {
                signal.notify_one();
                gate.notified().await;
                Ok(framework_sdk::Value::U64(1))
            }
        })
        .await
        .unwrap();
    world
        .lifecycle(framework_sdk::LifecycleAction::Start)
        .await
        .unwrap();
    world.ready().await.unwrap();
    let (caller, _events) = fixture.client().await;
    let remote = caller.world(1).await.unwrap();
    let target = remote
        .callable(
            schema::device::Type::TYPE_ID,
            Some(remote.entity(entity.id().to_u64()).unwrap()),
        )
        .unwrap();
    let pending = target
        .start(
            "read",
            framework_sdk::Value::Tuple(vec![]),
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    registration.unregister().await.unwrap();
    assert!(matches!(
        world
            .register(schema::device::Type::TYPE_ID, |_, _, _| async {
                Ok(framework_sdk::Value::U64(99))
            })
            .await,
        Err(framework_sdk::Error::Registered)
    ));
    let (replacement, _events) = fixture.client().await;
    let new_world = replacement.world(1).await.unwrap();
    let _new_registration = new_world
        .register(schema::device::Type::TYPE_ID, |_, _, _| async {
            Ok(framework_sdk::Value::U64(2))
        })
        .await
        .unwrap();
    new_world.ready().await.unwrap();
    release.notify_one();
    assert_eq!(
        pending.wait().await.unwrap().value,
        framework_sdk::Value::U64(1)
    );
    assert_eq!(
        target
            .call(
                "read",
                framework_sdk::Value::Tuple(vec![]),
                std::time::Duration::from_secs(5)
            )
            .await
            .unwrap()
            .value,
        framework_sdk::Value::U64(2)
    );
    replacement.close().await;
    caller.close().await;
    owner.close().await;
}

#[tokio::test]
async fn rejected_stream_call_preserves_remote_diagnostics_before_and_after_admission_wait() {
    let fixture = Fixture::new().await;
    let (client, _events) = fixture.client().await;
    let world = client.world(1).await.unwrap();
    let entity = world.create_entity().await.unwrap();
    world
        .attach(entity, schema::device::Type::TYPE_ID)
        .await
        .unwrap();
    world
        .lifecycle(framework_sdk::LifecycleAction::Start)
        .await
        .unwrap();
    let client_binding = schema::device::Client::new(
        world
            .callable(schema::device::Type::TYPE_ID, Some(entity))
            .unwrap(),
    )
    .unwrap();
    let mut call = client_binding
        .input(framework_sdk::StreamId::new(1).unwrap())
        .await
        .unwrap();
    assert!(
        matches!(call.streams().await,Err(framework_sdk::Error::Remote{code,..})if code=="implementation_unavailable")
    );
    assert!(
        matches!(call.wait().await,Err(framework_sdk::Error::Remote{code,..})if code=="implementation_unavailable")
    );
    client.close().await;
}

#[tokio::test]
async fn explicit_empty_tuple_payloads_stay_distinct_from_absent_result_arms() {
    let fixture = Fixture::new().await;
    let (client, _events) = fixture.client().await;
    let world = client.world(1).await.unwrap();
    let present = schema::tuple_result::TupleResult(Ok(framework_sdk::TupleUnit));
    let absent = schema::absent_result::AbsentResult(Ok(()));
    assert_eq!(world.encode_value(&present).unwrap(), [0x82, 0, 0x80]);
    assert_eq!(world.encode_value(&absent).unwrap(), [0x81, 0]);
    assert!(
        schema::tuple_result::TupleResult::from_value(framework_sdk::Value::named(
            schema::tuple_result::TupleResult::TYPE_ID,
            framework_sdk::Value::Result(Ok(None))
        ))
        .is_err()
    );
    client.close().await;
}

#[tokio::test]
async fn undrained_diagnostics_close_the_session_instead_of_silently_losing_changes() {
    let fixture = Fixture::new().await;
    let (controller, _events) = fixture.client().await;
    let world = controller.world(1).await.unwrap();
    let (slow, _events) = framework_sdk::Client::connect(
        &fixture.url,
        TOKEN,
        CAPS,
        framework_sdk::PeerConfig {
            event_queue: 1,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let remote = slow.world(1).await.unwrap();
    world
        .lifecycle(framework_sdk::LifecycleAction::Start)
        .await
        .unwrap();
    world
        .lifecycle(framework_sdk::LifecycleAction::Pause)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !slow.is_closed() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        remote.create_entity().await,
        Err(framework_sdk::Error::Closed)
    ));
    controller.close().await;
}
