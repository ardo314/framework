//! Exercise the separate Rust plugin through the public SDK and real runtime/NATS.
#[path = "../../../tools/testing/runtime.rs"]
#[allow(dead_code)]
mod runtime;

use examples_math::{
    affine_matrix4::AffineMatrix4, millimetres::Millimetres, position3::Position3,
    radians::Radians, rotation_vector3::RotationVector3, scale3::Scale3,
    transform_error::TransformError, transform_parent, transform3d, transformation3d,
};
use framework_sdk::{
    Capability, Client, EntityHandle, LifecycleAction, RemoteWorld, Value,
    protocol::{self, op, primitive, text, tuple, types},
};
use std::{
    f64::consts::{FRAC_PI_2, FRAC_PI_4},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const TOKEN: &str = "math-plugin-native-test-credential-00000001";
const BROWSER_TOKEN: &str = "math-plugin-browser-test-credential-0000001";
const CAPS: &[Capability] = &[
    Capability::Read,
    Capability::Write,
    Capability::Lifecycle,
    Capability::Invoke,
];

type TestResult<T = ()> = Result<T, runtime::Error>;
type MathResult<T> = Result<T, TransformError>;

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn position([x, y, z]: [f64; 3]) -> Position3 {
    Position3 {
        x: Millimetres(x),
        y: Millimetres(y),
        z: Millimetres(z),
    }
}

fn transform(
    translation: [f64; 3],
    rotation: [f64; 3],
    scale: [f64; 3],
) -> transformation3d::Value {
    let [x, y, z] = rotation.map(Radians);
    let [sx, sy, sz] = scale;
    transformation3d::Value {
        translation: position(translation),
        rotation: RotationVector3 { x, y, z },
        scale: Scale3 {
            x: sx,
            y: sy,
            z: sz,
        },
    }
}

fn check_point(result: MathResult<Position3>, expected: [f64; 3]) {
    let Position3 { x, y, z } = result.expect("point transformation failed");
    for (actual, expected) in [x.0, y.0, z.0].into_iter().zip(expected) {
        assert!((actual - expected).abs() < 1e-10, "{actual} != {expected}");
    }
}

async fn relationship(
    world: &RemoteWorld,
    action: u8,
    child: EntityHandle,
    parent: EntityHandle,
) -> TestResult {
    // The Rust SDK exposes structural parent queries and the public raw relationship mutation.
    let reply = world
        .request_raw(
            op::RELATIONSHIP,
            &types(vec![
                primitive("u8"),
                primitive("u64"),
                text(),
                primitive("u64"),
            ]),
            &tuple(vec![
                Value::U8(action),
                Value::U64(child.id().to_u64()),
                Value::String(transform_parent::Type::TYPE_ID.into()),
                Value::U64(parent.id().to_u64()),
            ]),
        )
        .await?;
    assert_eq!(
        protocol::Protocol::new(1024 * 1024)?.decode_body(&primitive("bool"), &reply.body)?,
        Value::Bool(true)
    );
    Ok(())
}

async fn create_hierarchy(world: &RemoteWorld) -> TestResult<[EntityHandle; 3]> {
    let root = world.create_entity().await?;
    let child = world.create_entity().await?;
    let leaf = world.create_entity().await?;
    world
        .set(
            root,
            &transform([10., 0., 0.], [0., 0., FRAC_PI_2], [2., 1., 1.]),
        )
        .await?;
    world
        .set(
            child,
            &transform([1., 0., 0.], [0., 0., FRAC_PI_2], [1.; 3]),
        )
        .await?;
    world
        .set(leaf, &transform([0., 3., 0.], [0.; 3], [1.; 3]))
        .await?;
    relationship(world, 0, child, root).await?;
    relationship(world, 0, leaf, child).await?;
    world.attach(leaf, transform3d::Type::TYPE_ID).await?;
    Ok([root, child, leaf])
}

async fn to_world(
    caller: &transform3d::Client,
    point: Position3,
) -> framework_sdk::Result<MathResult<Position3>> {
    Ok(caller.to_world(point).await?.wait().await?.value)
}

async fn to_local(
    caller: &transform3d::Client,
    point: Position3,
) -> framework_sdk::Result<MathResult<Position3>> {
    Ok(caller.to_local(point).await?.wait().await?.value)
}

async fn matrix(caller: &transform3d::Client) -> framework_sdk::Result<MathResult<AffineMatrix4>> {
    Ok(caller.get_world_transformation().await?.wait().await?.value)
}

async fn check_hierarchy(
    world: &RemoteWorld,
    plugin: &mut Process,
    [root, child, leaf]: [EntityHandle; 3],
) -> TestResult {
    world.lifecycle(LifecycleAction::Start).await?;
    let caller = transform3d::Client::for_entity(world, leaf)?;
    let origin = position([0.; 3]);
    let initial = timeout(Duration::from_secs(15), async {
        loop {
            assert!(plugin.0.try_wait()?.is_none(), "math plugin exited");
            match to_world(&caller, origin.clone()).await {
                Ok(result) => return Ok::<_, runtime::Error>(result),
                Err(framework_sdk::Error::Remote { code, .. })
                    if matches!(
                        code.as_str(),
                        "implementation_unavailable" | "plugin_not_ready"
                    ) =>
                {
                    sleep(Duration::from_millis(50)).await
                }
                Err(error) => return Err(error.into()),
            }
        }
    })
    .await??;
    check_point(initial, [10., -4., 0.]);
    let point = position([2., 1., 4.]);
    check_point(to_world(&caller, point.clone()).await?, [8., -6., 4.]);
    check_point(
        to_local(&caller, position([8., -6., 4.])).await?,
        [2., 1., 4.],
    );
    let value = matrix(&caller).await?.unwrap();
    assert_eq!(value.row3, (0., 0., 0., 1.));
    assert!((value.row1.3 + 4.).abs() < 1e-10);

    world
        .set(leaf, &transform([0., 4., 0.], [0.; 3], [1.; 3]))
        .await?;
    check_point(to_world(&caller, origin.clone()).await?, [10., -6., 0.]);
    relationship(world, 0, leaf, root).await?;
    assert_eq!(matrix(&caller).await?, Err(TransformError::MultipleParents));
    relationship(world, 1, leaf, root).await?;

    world
        .set(
            child,
            &transform([1., 0., 0.], [0., 0., FRAC_PI_4], [1.; 3]),
        )
        .await?;
    let shear = matrix(&caller).await?.unwrap();
    let dot =
        shear.row0.0 * shear.row0.1 + shear.row1.0 * shear.row1.1 + shear.row2.0 * shear.row2.1;
    assert!(dot.abs() > 1e-10, "expected shear to survive composition");
    let forward = to_world(&caller, point.clone()).await?.unwrap();
    check_point(to_local(&caller, forward).await?, [2., 1., 4.]);

    relationship(world, 0, root, leaf).await?;
    assert_eq!(
        to_world(&caller, origin.clone()).await?,
        Err(TransformError::Cycle)
    );
    relationship(world, 1, root, leaf).await?;
    assert!(world.remove::<transformation3d::Value>(root, None).await?);
    assert_eq!(
        to_world(&caller, origin.clone()).await?,
        Err(TransformError::MissingTransformation)
    );
    world
        .set(root, &transform([0.; 3], [0.; 3], [0., 1., 1.]))
        .await?;
    assert!(matrix(&caller).await?.is_ok());
    assert_eq!(
        to_local(&caller, origin.clone()).await?,
        Err(TransformError::Singular)
    );
    world
        .set(root, &transform([0.; 3], [0.; 3], [f64::INFINITY, 1., 1.]))
        .await?;
    assert_eq!(
        to_world(&caller, origin.clone()).await?,
        Err(TransformError::NonFinite)
    );
    relationship(world, 1, leaf, child).await?;
    check_point(to_world(&caller, origin).await?, [0., 4., 0.]);
    world.lifecycle(LifecycleAction::Stop).await?;
    Ok(())
}

async fn start_runtime(origin: Option<&str>) -> TestResult<runtime::Runtime> {
    let sources: Vec<_> = examples_math::SCHEMA_SOURCES
        .iter()
        .map(|source| source.source)
        .collect();
    let mut credentials = vec![runtime::grant(
        TOKEN,
        "native",
        &[1],
        &[
            Capability::Read,
            Capability::Write,
            Capability::Execute,
            Capability::Lifecycle,
            Capability::Invoke,
        ],
    )];
    let network = if let Some(origin) = origin {
        credentials.push(runtime::grant(
            BROWSER_TOKEN,
            "browser",
            &[1],
            &[Capability::Read, Capability::Write],
        ));
        serde_json::json!({"allowed_origins": [origin]})
    } else {
        serde_json::json!({})
    };
    runtime::Runtime::start(&sources, 1, credentials, network).await
}

fn launch_plugin(url: &str) -> TestResult<Process> {
    Ok(Process(
        Command::new(env!("CARGO_BIN_EXE_math-plugin"))
            .env("FRAMEWORK_URL", url)
            .env("FRAMEWORK_WORLD", "1")
            .env("FRAMEWORK_CREDENTIAL", TOKEN)
            .stdin(Stdio::null())
            .spawn()?,
    ))
}

#[tokio::test]
async fn native_math_plugin_hierarchy() -> TestResult {
    let mut runtime = start_runtime(None).await?;
    let mut plugin = launch_plugin(&runtime.url)?;
    let (client, _diagnostics) =
        Client::connect(&runtime.url, TOKEN, CAPS, Default::default()).await?;
    let world = client.world(1).await?;
    let entities = create_hierarchy(&world).await?;
    check_hierarchy(&world, &mut plugin, entities).await?;
    client.close().await;
    drop(plugin);
    runtime.stop().await?;
    Ok(())
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

async fn start_inspector() -> TestResult<(Process, String)> {
    let mut inspector = Process(
        Command::new("node")
            .arg(root().join("apps/inspector/server.mjs"))
            .args(["--listen", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let stdout = inspector
        .0
        .stdout
        .take()
        .ok_or("inspector stdout unavailable")?;
    let origin = timeout(
        Duration::from_secs(15),
        tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            BufReader::new(stdout).read_line(&mut line)?;
            Ok::<_, std::io::Error>(line.trim().to_owned())
        }),
    )
    .await???;
    assert!(
        origin.starts_with("http://127.0.0.1:"),
        "invalid inspector origin: {origin}"
    );
    Ok((inspector, origin))
}

async fn browser_hierarchy(url: &str, origin: &str) -> TestResult<[u64; 3]> {
    let mut browser = Process(
        Command::new("node")
            .arg(root().join("apps/inspector/tests/math-hierarchy.mjs"))
            .env("MATH_INSPECTOR_ORIGIN", origin)
            .env("FRAMEWORK_URL", url)
            .env("MATH_BROWSER_CREDENTIAL", BROWSER_TOKEN)
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let status = timeout(Duration::from_secs(120), async {
        loop {
            if let Some(status) = browser.0.try_wait()? {
                return Ok::<_, std::io::Error>(status);
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    assert!(status.success(), "inspector hierarchy creation failed");
    let mut stdout = String::new();
    browser
        .0
        .stdout
        .take()
        .ok_or("browser stdout unavailable")?
        .read_to_string(&mut stdout)?;
    let ids: [String; 3] = serde_json::from_str(&stdout)?;
    Ok([ids[0].parse()?, ids[1].parse()?, ids[2].parse()?])
}

#[tokio::test]
#[ignore = "requires built inspector and Playwright Chromium"]
async fn inspector_math_plugin_hierarchy() -> TestResult {
    let (_inspector, origin) = start_inspector().await?;
    let mut runtime = start_runtime(Some(&origin)).await?;
    let mut plugin = launch_plugin(&runtime.url)?;
    let [root, child, leaf] = browser_hierarchy(&runtime.url, &origin).await?;
    let (client, _diagnostics) =
        Client::connect(&runtime.url, TOKEN, CAPS, Default::default()).await?;
    let world = client.world(1).await?;
    check_hierarchy(
        &world,
        &mut plugin,
        [
            world.entity(root)?,
            world.entity(child)?,
            world.entity(leaf)?,
        ],
    )
    .await?;
    client.close().await;
    drop(plugin);
    runtime.stop().await?;
    Ok(())
}
