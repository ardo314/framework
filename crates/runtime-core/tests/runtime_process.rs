//! Acceptance of the independently running executable through the independent SDK.
use framework_sdk::{Capability, Client, LifecycleAction, PeerConfig, Value, WorldState};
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
        let result = Command::new(env!("CARGO_BIN_EXE_framework-runtime"))
            .args(["init", "--config"])
            .arg(self.config())
            .output()
            .unwrap();
        assert!(result.status.success());
        serde_json::from_slice(&fs::read(self.config()).unwrap()).unwrap()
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
    url: String,
}
impl Process {
    async fn start(directory: &Directory) -> Self {
        Self::start_mode(directory, true).await
    }
    async fn start_mode(directory: &Directory, stdin: bool) -> Self {
        let log = fs::File::create(directory.0.join("runtime.log")).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_framework-runtime"));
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
            process.url.starts_with("ws://127.0.0.1:"),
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
    }
}
async fn client(
    url: &str,
    token: &str,
    caps: &[Capability],
    origin: Option<String>,
) -> (
    Client,
    tokio::sync::mpsc::Receiver<framework_sdk::Diagnostic>,
) {
    Client::connect(
        url,
        token,
        caps,
        PeerConfig {
            origin,
            io_timeout: Duration::from_secs(2),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}
async fn health(url: &str) -> String {
    let address = url
        .strip_prefix("ws://")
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
async fn independent_process_serves_native_and_browser_clients_and_recovers_inactive_state() {
    timeout(Duration::from_secs(30),async {
        let directory=Directory::new();let mut config=directory.initialize();
        config["listen"]=json!("127.0.0.1:0");config["network"]["max_sessions"]=json!(2);
        config["worlds"][0]["schemas"]=json!(["counter.framework"]);
        fs::write(directory.0.join("counter.framework"),"package test:runtime@1.0.0; component counter { value: u64 } service worker { read: func() -> u64; }").unwrap();
        directory.write(&config);
        let native=config["credentials"][0]["token"].as_str().unwrap();let browser=config["credentials"][1]["token"].as_str().unwrap();
        let mut process=Process::start(&directory).await;
        assert!(health(&process.url).await.starts_with("HTTP/1.1 200"));
        let caps=[Capability::Read,Capability::Write,Capability::Execute,Capability::Lifecycle,Capability::Invoke];
        let (plugin,_events)=client(&process.url,native,&caps,None).await;let world=plugin.world(1).await.unwrap();
        let entity=world.create_entity().await.unwrap();
        world.set_dynamic(entity,"test:runtime@1.0.0/counter",&Value::Record(std::collections::BTreeMap::from([("value".into(),Value::U64(147))])),None).await.unwrap();
        world.declare_service("test:runtime@1.0.0/worker").await.unwrap();
        let _registration=world.register("test:runtime@1.0.0/worker",|_,method,_|async move {assert_eq!(method,"read");Ok(Value::U64(42))}).await.unwrap();
        world.lifecycle(LifecycleAction::Start).await.unwrap();world.ready().await.unwrap();
        let (viewer,_browser_events)=client(&process.url,browser,&[Capability::Read,Capability::Invoke],Some("http://127.0.0.1:8080".into())).await;
        let remote=viewer.world(1).await.unwrap();
        let call=remote.callable("test:runtime@1.0.0/worker",None).unwrap().call("read",Value::Tuple(vec![]),Duration::from_secs(2)).await.unwrap();assert_eq!(call.value,Value::U64(42));
        assert!(Client::connect(&process.url,native,&[Capability::Read],PeerConfig::default()).await.is_err());
        viewer.close().await;plugin.close().await;process.stop().await;
        assert!(!directory.0.join("framework-data/checkpoints/.lock").exists());
        let log=fs::read_to_string(directory.0.join("runtime.log")).unwrap();assert!(log.contains("shutdown_complete"));assert!(!log.contains(native));assert!(!log.contains(browser));
        let mut changed=config.clone();changed["worlds"].as_array_mut().unwrap().push(json!({"schemas":[]}));directory.write(&changed);
        let rejected=Command::new(env!("CARGO_BIN_EXE_framework-runtime")).arg("--config").arg(directory.config()).output().unwrap();
        assert!(!rejected.status.success());assert!(String::from_utf8(rejected.stderr).unwrap().contains("recovered world count differs"));directory.write(&config);
        let mut restored=Process::start(&directory).await;
        let (fresh,_events)=client(&restored.url,native,&caps,None).await;let recovered=fresh.world(1).await.unwrap();
        assert_eq!(recovered.lifecycle(LifecycleAction::Inspect).await.unwrap().state,WorldState::Inactive);
        assert!(matches!(recovered.get_dynamic(entity,"test:runtime@1.0.0/counter").await,Err(framework_sdk::Error::Context)));
        let address=recovered.entity(entity.id().to_u64()).unwrap();
        assert_eq!(recovered.get_dynamic(address,"test:runtime@1.0.0/counter").await.unwrap().value,Some(Value::Record(std::collections::BTreeMap::from([("value".into(),Value::U64(147))]))));
        fresh.close().await;restored.stop().await;
    }).await.unwrap();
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
    let repeat = Command::new(env!("CARGO_BIN_EXE_framework-runtime"))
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
        let output = Command::new(env!("CARGO_BIN_EXE_framework-runtime"))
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
        !Command::new(env!("CARGO_BIN_EXE_framework-runtime"))
            .arg("--config")
            .arg(directory.config())
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!directory.0.join("framework-data").exists());
}

#[tokio::test]
async fn checkpoint_exhaustion_is_observable_and_health_recovers_after_state_is_reduced() {
    timeout(Duration::from_secs(20), async {
        let directory = Directory::new();
        let mut config = directory.initialize();
        config["listen"] = json!("127.0.0.1:0");
        config["checkpoint_interval_ms"] = json!(50);
        config["snapshots"] = json!({"max_entities_per_world":1});
        directory.write(&config);
        let mut process = Process::start(&directory).await;
        let (client, _events) = client(
            &process.url,
            config["credentials"][0]["token"].as_str().unwrap(),
            &[Capability::Read, Capability::Write],
            None,
        )
        .await;
        let world = client.world(1).await.unwrap();
        world.create_entity().await.unwrap();
        let excess = world.create_entity().await.unwrap();
        loop {
            if health(&process.url).await.starts_with("HTTP/1.1 503") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        world.delete_entity(excess).await.unwrap();
        loop {
            if health(&process.url).await.starts_with("HTTP/1.1 200") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        client.close().await;
        process.stop().await;
    })
    .await
    .unwrap();
}
