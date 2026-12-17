//! Launch the actual runtime application; use only its configuration and public endpoints.
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

pub fn capability(value: framework_sdk::Capability) -> &'static str {
    use framework_sdk::Capability;
    match value {
        Capability::Read => "read",
        Capability::Write => "write",
        Capability::InstallSchema => "install-schema",
        Capability::Execute => "execute",
        Capability::Lifecycle => "lifecycle",
        Capability::Invoke => "invoke",
    }
}
pub fn grant(
    token: &str,
    kind: &str,
    worlds: &[u64],
    capabilities: &[framework_sdk::Capability],
) -> Value {
    json!({"token":token,"kind":kind,"worlds":worlds,"capabilities":capabilities.iter().copied().map(capability).collect::<Vec<_>>()})
}
fn find_executable(current: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "framework-runtime.exe"
    } else {
        "framework-runtime"
    };
    // Cargo may nest test executables below build/<package>/<hash>/out rather
    // than deps/. Search enclosing directories instead of assuming two levels.
    current
        .ancestors()
        .skip(1)
        .map(|directory| directory.join(name))
        .find(|path| path.is_file())
}
fn executable() -> Result<PathBuf, Error> {
    if let Some(path) = std::env::var_os("FRAMEWORK_RUNTIME_BIN") {
        return Ok(PathBuf::from(path));
    }
    find_executable(&std::env::current_exe()?).ok_or_else(|| {
        "build the runtime first: cargo build -p framework-runtime --bin framework-runtime --locked (or set FRAMEWORK_RUNTIME_BIN)".into()
    })
}

struct Directory(PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        if let (Ok(path), Ok(root)) = (
            fs::canonicalize(&self.0),
            fs::canonicalize(std::env::temp_dir()),
        ) {
            if path.parent() == Some(root.as_path())
                && path
                    .file_name()
                    .is_some_and(|p| p.to_string_lossy().starts_with("framework-sdk-runtime-"))
            {
                let _ = fs::remove_dir_all(path);
            }
        }
    }
}

struct Broker(Child);
impl Drop for Broker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Read only this broker's port file, after NATS has bound its listeners.
pub async fn broker_addresses(child: &mut Child, directory: &Path) -> Result<Value, Error> {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some(status) = child.try_wait()? {
                return Err(format!("broker exited during startup: {status}").into());
            }
            for entry in fs::read_dir(directory)? {
                let path = entry?.path();
                if path
                    .extension()
                    .is_some_and(|extension| extension == "ports")
                {
                    // NATS may still be writing the file on this iteration.
                    if let Ok(value) = serde_json::from_slice::<Value>(&fs::read(path)?) {
                        if value["nats"][0].as_str().is_some() {
                            return Ok(value);
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?
}
pub struct Runtime {
    _broker: Option<Broker>,
    child: Option<Child>,
    directory: Directory,
    binary: PathBuf,
    pub url: String,
}
impl Runtime {
    pub async fn start(
        sources: &[&str],
        worlds: usize,
        credentials: Vec<Value>,
        network: Value,
    ) -> Result<Self, Error> {
        Self::start_with_nats(sources, worlds, credentials, network, None).await
    }
    pub async fn start_with_nats(
        sources: &[&str],
        worlds: usize,
        credentials: Vec<Value>,
        network: Value,
        nats: Option<Value>,
    ) -> Result<Self, Error> {
        let binary = executable()?;
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = Directory(std::env::temp_dir().join(format!(
            "framework-sdk-runtime-{}-{timestamp}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )));
        fs::create_dir(&directory.0)?;
        let mut schemas = Vec::new();
        for (index, source) in sources.iter().enumerate() {
            let name = format!("schema-{index}.framework");
            fs::write(directory.0.join(&name), source)?;
            schemas.push(name);
        }
        let mut config = json!({"version":1,"listen":"127.0.0.1:0","data_dir":"data","credentials":credentials,"network":network,"nats":nats,"worlds":(0..worlds).map(|_|json!({"schemas":schemas})).collect::<Vec<_>>()});
        let own_broker = config["nats"].is_null();
        if own_broker {
            config["nats"] = json!({"url":"nats://127.0.0.1:4222","browser_url":"ws://127.0.0.1:9222","service_user":"runtime","service_password":nkeys::KeyPair::new_user().seed()?,"issuer_seed":nkeys::KeyPair::new_account().seed()?});
        }
        fs::write(
            directory.0.join("runtime.json"),
            serde_json::to_vec(&config)?,
        )?;
        let broker = if own_broker {
            let rendered = Command::new(&binary)
                .args(["nats-config", "--config"])
                .arg(directory.0.join("runtime.json"))
                .output()?;
            if !rendered.status.success() {
                return Err("could not generate NATS fixture configuration".into());
            }
            let rendered = String::from_utf8(rendered.stdout)?
                .replace("127.0.0.1:4222", "127.0.0.1:-1")
                .replace("127.0.0.1:9222", "127.0.0.1:-1");
            fs::write(directory.0.join("nats.conf"), rendered)?;
            let mut broker = Broker(
                Command::new(
                    std::env::var_os("NATS_SERVER_BIN").unwrap_or_else(|| "nats-server".into()),
                )
                .arg("-c")
                .arg(directory.0.join("nats.conf"))
                .arg("--ports_file_dir")
                .arg(&directory.0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::from(fs::File::create(directory.0.join("nats.log"))?))
                .spawn()?,
            );
            let addresses = broker_addresses(&mut broker.0, &directory.0).await?;
            config["nats"]["url"] = addresses["nats"][0].clone();
            config["nats"]["browser_url"] = addresses["websocket"][0].clone();
            fs::write(
                directory.0.join("runtime.json"),
                serde_json::to_vec(&config)?,
            )?;
            Some(broker)
        } else {
            None
        };
        let mut runtime = Self {
            _broker: broker,
            child: None,
            directory,
            binary,
            url: String::new(),
        };
        runtime.launch().await?;
        Ok(runtime)
    }
    async fn launch(&mut self) -> Result<(), Error> {
        let log = fs::File::create(self.directory.0.join("runtime.log"))?;
        let mut child = Command::new(&self.binary)
            .args(["serve", "--config"])
            .arg(self.directory.0.join("runtime.json"))
            .arg("--shutdown-stdin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log))
            .spawn()?;
        let output = child.stdout.take().ok_or("runtime stdout unavailable")?;
        self.child = Some(child);
        let url = timeout(
            Duration::from_secs(30),
            tokio::task::spawn_blocking(move || -> std::io::Result<String> {
                let mut url = String::new();
                BufReader::new(output).read_line(&mut url)?;
                Ok(url.trim().to_owned())
            }),
        )
        .await???;
        if !url.starts_with("ws://127.0.0.1:") && !url.starts_with("http://127.0.0.1:") {
            return Err(format!(
                "runtime startup failed: {}",
                fs::read_to_string(self.directory.0.join("runtime.log"))?
            )
            .into());
        }
        self.url = url;
        Ok(())
    }
    pub async fn stop(&mut self) -> Result<(), Error> {
        if let Some(child) = &mut self.child {
            if let Some(mut input) = child.stdin.take() {
                writeln!(input, "stop")?;
            }
            let status = timeout(Duration::from_secs(15), async {
                loop {
                    if let Some(status) = child.try_wait()? {
                        break Ok::<_, std::io::Error>(status);
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await??;
            if !status.success() {
                return Err(format!(
                    "runtime shutdown failed: {}",
                    fs::read_to_string(self.directory.0.join("runtime.log"))?
                )
                .into());
            }
        }
        self.child = None;
        Ok(())
    }
    pub async fn restart(&mut self) -> Result<(), Error> {
        self.stop().await?;
        self.launch().await
    }
    pub async fn wait_for_exit(&mut self) -> Result<std::process::ExitStatus, Error> {
        let child = self.child.as_mut().ok_or("runtime already stopped")?;
        timeout(Duration::from_secs(10), async {
            loop {
                if let Some(status) = child.try_wait()? {
                    return Ok(status);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Seed durable bytes over the authenticated public HTTP API, without store access.
pub async fn upload_blob(
    url: &str,
    session: &[u8],
    world: u64,
    content: &[u8],
) -> Result<(), Error> {
    use sha2::{Digest, Sha256};
    fn hex(bytes: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        bytes
            .iter()
            .flat_map(|b| {
                [
                    char::from(HEX[usize::from(b >> 4)]),
                    char::from(HEX[usize::from(b & 15)]),
                ]
            })
            .collect()
    }
    let address = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|v| v.split('/').next())
        .ok_or("expected loopback WebSocket endpoint")?;
    timeout(Duration::from_secs(15), async {
        let busy_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let request=format!("PUT /v1/blobs/{world}/{} HTTP/1.1\r\nHost: {address}\r\nx-framework-session: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",hex(&Sha256::digest(content)),hex(session),content.len());
        loop {
            let attempt = async {
                let mut socket = tokio::net::TcpStream::connect(address).await?;
                socket.write_all(request.as_bytes()).await?;
                for chunk in content.chunks(65536) {
                    socket.write_all(chunk).await?;
                }
                let mut response = Vec::new();
                socket.take(4097).read_to_end(&mut response).await?;
                if response.is_empty() {
                    return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
                }
                Ok(response)
            }.await;
            let response = match attempt {
                Ok(response) => response,
                Err(error) if matches!(error.kind(), std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::UnexpectedEof)
                    && tokio::time::Instant::now() < busy_deadline => {
                    // Fixed bytes and digest make a lost-response retry idempotent.
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if response.len() > 4096 || !response.starts_with(b"HTTP/1.1 ") {
                return Err("invalid public blob fixture upload response".into());
            }
            if response.starts_with(b"HTTP/1.1 201 ") {
                return Ok::<_, Error>(());
            }
            // Retry an explicit busy rejection without changing the content key.
            if response.starts_with(b"HTTP/1.1 429 ")
                && tokio::time::Instant::now() < busy_deadline
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
            let status = response.get(9..12).and_then(|v| std::str::from_utf8(v).ok()).unwrap_or("invalid");
            return Err(format!("public blob fixture upload failed: HTTP {status}").into());
        }
    }).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fixture_upload_retries_busy_or_disconnect_with_identical_content() {
        for statuses in [vec![429, 201], vec![0, 201], vec![403], vec![500]] {
            let success = statuses.last() == Some(&201);
            let final_status = *statuses.last().unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}/v1/ws", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let mut first_request = None;
                for status in statuses {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        assert!(request.len() < 4096);
                        request.push(socket.read_u8().await.unwrap());
                    }
                    let mut body = [0; 7];
                    socket.read_exact(&mut body).await.unwrap();
                    assert_eq!(&body, b"fixture");
                    if let Some(first) = &first_request {
                        assert_eq!(&request, first);
                    } else {
                        first_request = Some(request);
                    }
                    if status != 0 {
                        socket.write_all(format!("HTTP/1.1 {status} fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
                    }
                }
            });
            let result = upload_blob(&url, &[1; 32], 1, b"fixture").await;
            assert_eq!(result.is_ok(), success);
            if !success {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains(&format!("HTTP {final_status}"))
                );
            }
            server.await.unwrap();
        }
    }

    #[test]
    fn locates_runtime_for_flat_and_nested_cargo_test_layouts() {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = Directory(std::env::temp_dir().join(format!(
            "framework-sdk-runtime-layout-{}-{timestamp}",
            std::process::id()
        )));
        let profile = directory.0.join("debug");
        fs::create_dir_all(&profile).unwrap();
        let binary = profile.join(if cfg!(windows) {
            "framework-runtime.exe"
        } else {
            "framework-runtime"
        });
        let nested = profile.join("build/framework-sdk/hash/out/integration");
        assert!(find_executable(&nested).is_none());
        fs::write(&binary, b"fixture executable").unwrap();
        for test in [
            profile.join("deps/integration"),
            profile.join("examples/plugin"),
            nested,
        ] {
            assert_eq!(find_executable(&test), Some(binary.clone()));
        }
    }
}
