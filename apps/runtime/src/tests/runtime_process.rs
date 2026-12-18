//! Runtime-only process lifecycle acceptance; no SDK implementation is imported.
use crate::{CheckpointStore, EntityId, SnapshotLimits, Value, WorldState, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use serde_json::{Value as Json, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

fn runtime_executable() -> PathBuf {
    if let Some(path) = std::env::var_os("FRAMEWORK_RUNTIME_BIN") {
        return PathBuf::from(path);
    }
    let current = std::env::current_exe().unwrap();
    current
        .ancestors()
        .skip(1)
        .map(|directory| {
            directory.join(if cfg!(windows) {
                "framework-runtime.exe"
            } else {
                "framework-runtime"
            })
        })
        .find(|path| path.is_file())
        .expect("build framework-runtime first or set FRAMEWORK_RUNTIME_BIN")
}

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("framework-runtime-{}-{unique}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        Self(directory)
    }
    fn config(&self) -> PathBuf {
        self.0.join("runtime.json")
    }
    fn initialize(&self) -> Json {
        let result = Command::new(runtime_executable())
            .args(["init", "--config"])
            .arg(self.config())
            .output()
            .unwrap();
        assert!(result.status.success());
        let mut config: Json = serde_json::from_slice(&fs::read(self.config()).unwrap()).unwrap();
        let port = || {
            std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port()
        };
        config["nats"]["url"] = json!(format!("nats://127.0.0.1:{}", port()));
        config["nats"]["browser_url"] = json!(format!("ws://127.0.0.1:{}", port()));
        self.write(&config);
        config
    }
    fn write(&self, config: &Json) {
        fs::write(self.config(), serde_json::to_vec(config).unwrap()).unwrap();
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let directory = fs::canonicalize(&self.0).unwrap();
        let temporary = fs::canonicalize(std::env::temp_dir()).unwrap();
        assert_eq!(directory.parent(), Some(temporary.as_path()));
        fs::remove_dir_all(directory).unwrap();
    }
}
struct Process {
    child: Child,
    broker: Child,
    url: String,
}
impl Process {
    async fn start(directory: &Directory) -> Self {
        Self::start_mode(directory, true).await
    }
    async fn start_mode(directory: &Directory, stdin: bool) -> Self {
        let broker_config = Command::new(runtime_executable())
            .args(["nats-config", "--config"])
            .arg(directory.config())
            .output()
            .unwrap();
        assert!(broker_config.status.success());
        fs::write(directory.0.join("nats.conf"), broker_config.stdout).unwrap();
        let broker = Command::new(
            std::env::var_os("NATS_SERVER_BIN").unwrap_or_else(|| "nats-server".into()),
        )
        .arg("-c")
        .arg(directory.0.join("nats.conf"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("install nats-server or set NATS_SERVER_BIN");
        let config: Json = serde_json::from_slice(&fs::read(directory.config()).unwrap()).unwrap();
        let address = config["nats"]["url"]
            .as_str()
            .unwrap()
            .strip_prefix("nats://")
            .unwrap();
        timeout(Duration::from_secs(5), async {
            while tokio::net::TcpStream::connect(address).await.is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let log = fs::File::create(directory.0.join("runtime.log")).unwrap();
        let mut command = Command::new(runtime_executable());
        command.args(["serve", "--config"]).arg(directory.config());
        if stdin {
            command.arg("--shutdown-stdin");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log))
            .spawn()
            .unwrap();
        let output = child.stdout.take().unwrap();
        let mut process = Self {
            child,
            broker,
            url: String::new(),
        };
        process.url = timeout(
            Duration::from_secs(15),
            tokio::task::spawn_blocking(move || {
                let mut line = String::new();
                BufReader::new(output).read_line(&mut line).unwrap();
                line.trim().to_owned()
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            process.url.starts_with("http://127.0.0.1:"),
            "{}",
            fs::read_to_string(directory.0.join("runtime.log")).unwrap()
        );
        process
    }
    async fn stop(&mut self) {
        writeln!(self.child.stdin.as_mut().unwrap(), "stop").unwrap();
        self.child.stdin.take();
        self.wait().await;
    }
    async fn wait(&mut self) {
        let status = timeout(Duration::from_secs(10), async {
            loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(status.success());
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = self.broker.kill();
        let _ = self.broker.wait();
    }
}
async fn health(url: &str) -> String {
    let address = url
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap();
    let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
    socket
        .write_all(
            format!("GET /health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut output = String::new();
    socket.read_to_string(&mut output).await.unwrap();
    output
}

#[tokio::test]
async fn process_recovers_runtime_checkpoint_and_rejects_world_slot_remapping() {
    timeout(Duration::from_secs(30), async {
        let directory = Directory::new();
        let mut config = directory.initialize();
        config["listen"] = json!("127.0.0.1:0");
        let schema_root =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/schemas/zivid");
        config["worlds"][0]["schemas"] = json!([schema_root]);
        directory.write(&config);
        let mut store = WorldStore::new().unwrap();
        let id = store.create_world().unwrap();
        let world = store.world_mut(id).unwrap();
        let packages = compile_packages(&[SchemaSource {
            name: "counter",
            text: "package test:runtime@1.0.0; component counter { value: u64 }",
        }])
        .unwrap();
        world.install_packages(&packages).unwrap();
        let entity = world.create_entity().unwrap();
        let component = world.component_type("test:runtime@1.0.0/counter").unwrap();
        world
            .set_component(
                entity,
                &component,
                Value::Record(std::collections::BTreeMap::from([(
                    "value".into(),
                    Value::U64(147),
                )])),
            )
            .unwrap();
        world.start().unwrap();
        assert_eq!(world.state(), WorldState::Running);
        let data = directory.0.join("framework-data/checkpoints");
        let mut checkpoints = CheckpointStore::open(&data, SnapshotLimits::default()).unwrap();
        checkpoints
            .save(&store.snapshot(SnapshotLimits::default()).unwrap())
            .unwrap();
        drop(checkpoints);
        let mut process = Process::start(&directory).await;
        assert!(health(&process.url).await.starts_with("HTTP/1.1 200"));
        process.stop().await;
        assert!(!data.join(".lock").exists());
        let log = fs::read_to_string(directory.0.join("runtime.log")).unwrap();
        assert!(log.contains("shutdown_complete"));
        for credential in config["credentials"].as_array().unwrap() {
            assert!(!log.contains(credential["token"].as_str().unwrap()));
        }
        let checkpoints = CheckpointStore::open(&data, SnapshotLimits::default()).unwrap();
        let restored = checkpoints.recover().unwrap().unwrap();
        let restored_id = restored.worlds().next().unwrap();
        let world = restored.world(restored_id).unwrap();
        let installed = world
            .packages()
            .map(|p| p.schema().package.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert!(installed.contains("examples:camera@1.0.0"));
        assert!(installed.contains("examples:zivid@1.0.0"));
        assert_eq!(world.state(), WorldState::Inactive);
        let entity = world
            .entity(EntityId::from_u64(entity.id().to_u64()).unwrap())
            .unwrap();
        let component = world.component_type("test:runtime@1.0.0/counter").unwrap();
        assert_eq!(
            world.component(entity, &component).unwrap(),
            Some(&Value::Record(std::collections::BTreeMap::from([(
                "value".into(),
                Value::U64(147)
            )])))
        );
        drop(checkpoints);
        config["worlds"]
            .as_array_mut()
            .unwrap()
            .push(json!({"schemas":[]}));
        directory.write(&config);
        let rejected = Command::new(runtime_executable())
            .arg("--config")
            .arg(directory.config())
            .output()
            .unwrap();
        assert!(!rejected.status.success());
        assert!(
            String::from_utf8(rejected.stderr)
                .unwrap()
                .contains("recovered world count differs")
        );
    })
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn sigterm_immediately_after_readiness_performs_a_final_checkpoint_and_unlocks_storage() {
    timeout(Duration::from_secs(20), async {
        let directory = Directory::new();
        let mut config = directory.initialize();
        config["listen"] = json!("127.0.0.1:0");
        directory.write(&config);
        let mut process = Process::start_mode(&directory, false).await;
        assert!(
            Command::new("kill")
                .arg("-TERM")
                .arg(process.child.id().to_string())
                .status()
                .unwrap()
                .success()
        );
        process.wait().await;
        assert!(
            !directory
                .0
                .join("framework-data/checkpoints/.lock")
                .exists()
        );
        assert!(
            fs::read_to_string(directory.0.join("runtime.log"))
                .unwrap()
                .contains("shutdown_complete")
        );
    })
    .await
    .unwrap();
}

#[test]
fn setup_never_overwrites_credentials_and_invalid_configuration_fails_without_exposing_them() {
    let directory = Directory::new();
    let original = directory.initialize();
    let bytes = fs::read(directory.config()).unwrap();
    let repeat = Command::new(runtime_executable())
        .args(["init", "--config"])
        .arg(directory.config())
        .output()
        .unwrap();
    assert!(!repeat.status.success());
    assert_eq!(fs::read(directory.config()).unwrap(), bytes);
    for (field, value) in [
        ("version", json!(2)),
        ("checkpoint_interval_ms", json!(0)),
        ("unknown", json!("private-config-value")),
    ] {
        let mut bad = original.clone();
        bad[field] = value;
        directory.write(&bad);
        let output = Command::new(runtime_executable())
            .arg("--config")
            .arg(directory.config())
            .output()
            .unwrap();
        assert!(!output.status.success());
        let log = String::from_utf8(output.stderr).unwrap();
        assert!(!log.contains(original["credentials"][0]["token"].as_str().unwrap()));
        assert!(!log.contains("private-config-value"));
    }
    assert!(!directory.0.join("framework-data").exists());
    let mut bad = original.clone();
    bad["credentials"][1]["capabilities"] = json!(["execute"]);
    directory.write(&bad);
    assert!(
        !Command::new(runtime_executable())
            .arg("--config")
            .arg(directory.config())
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!directory.0.join("framework-data").exists());
}
