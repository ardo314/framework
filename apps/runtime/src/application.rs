//! Standalone host composition. All client access uses the public network contract.
use crate::{
    BlobLimits, BlobStore, CheckpointStore, SnapshotLimits, WorldStore,
    network::{
        Capability, CredentialGrant, ParticipantKind, PersistenceStatus, Server, ServerConfig,
    },
};
use axum::{Json, http::StatusCode, routing::get};
use framework_schema::{SchemaSource, compile_packages};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{File, OpenOptions},
    future::Future,
    io::{BufRead, BufReader, Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{sync::oneshot, time::timeout};

const USAGE: &str = "framework-runtime [init|init-nats|serve|nats-config] [--config FILE] [--shutdown-stdin]\n\ninit creates a local configuration with fresh credentials (never overwrites).\ninit-nats creates a configuration for Core NATS sessions.\nnats-config prints a broker configuration for a runtime with NATS configured.\nserve is the default; config defaults to runtime.local.json. Ctrl+C/SIGTERM stops\nthe host and checkpoints state. --shutdown-stdin selects line/EOF shutdown instead\nof console signals for supervised runs.";
const CONFIG_BYTES: usize = 1024 * 1024;
const SCHEMA_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Configuration(&'static str),
    #[error("runtime I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Network(#[from] crate::network::ConfigError),
    #[error(transparent)]
    World(#[from] crate::Error),
    #[error(transparent)]
    Checkpoint(#[from] crate::PersistenceError),
    #[error(transparent)]
    Blob(#[from] crate::BlobError),
    #[error(transparent)]
    Schema(#[from] framework_schema::PackageError),
    #[error(transparent)]
    SchemaDirectory(#[from] framework_schema::DirectoryError),
    #[error("runtime worker failed")]
    Worker,
    #[error(transparent)]
    Nats(#[from] crate::network::nats::Error),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    version: u8,
    #[serde(default = "default_listen")]
    listen: SocketAddr,
    data_dir: PathBuf,
    worlds: Vec<WorldConfig>,
    credentials: Vec<Credential>,
    #[serde(default)]
    network: ServerConfig,
    #[serde(default)]
    nats: Option<crate::network::nats::Config>,
    #[serde(default)]
    snapshots: SnapshotLimits,
    #[serde(default)]
    blobs: BlobLimits,
    #[serde(default = "checkpoint_interval")]
    checkpoint_interval_ms: u64,
    #[serde(default = "shutdown_timeout")]
    shutdown_timeout_ms: u64,
}
fn default_listen() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 7760))
}
fn checkpoint_interval() -> u64 {
    5000
}
fn shutdown_timeout() -> u64 {
    5000
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorldConfig {
    #[serde(default)]
    schemas: Vec<PathBuf>,
}
// Deliberately no Debug implementation: diagnostics must not print credentials.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Credential {
    token: String,
    kind: ParticipantKind,
    worlds: Vec<u64>,
    capabilities: Vec<Capability>,
}

impl Config {
    fn validate(&self) -> Result<(), Error> {
        if self.version != 1
            || self.worlds.is_empty()
            || self.worlds.len() > self.network.max_worlds
            || self.worlds.len() > self.snapshots.max_worlds
            || self.credentials.is_empty()
            || self.credentials.len() > 256
            || self.data_dir.as_os_str().is_empty()
        {
            return Err(Error::Configuration(
                "invalid runtime version, world count, data directory or credential count",
            ));
        }
        self.network.validate()?;
        if self.nats.is_none() {
            return Err(Error::Configuration(
                "NATS configuration required; see docs/nats.md to migrate an existing configuration",
            ));
        }
        if let Some(nats) = &self.nats {
            nats.validate()?;
        }
        for millis in [self.checkpoint_interval_ms, self.shutdown_timeout_ms] {
            if millis == 0 || millis > 3_600_000 {
                return Err(Error::Configuration(
                    "runtime intervals must be 1..3600000 milliseconds",
                ));
            }
        }
        if self.snapshots.max_bytes < 48 || self.snapshots.value_encoding.max_depth > 128 {
            return Err(Error::Configuration("invalid snapshot limits"));
        }
        let mut tokens = BTreeSet::new();
        for credential in &self.credentials {
            if !tokens.insert(&credential.token)
                || credential.worlds.is_empty()
                || credential
                    .worlds
                    .iter()
                    .any(|id| *id == 0 || *id > self.worlds.len() as u64)
                || credential.worlds.iter().collect::<BTreeSet<_>>().len()
                    != credential.worlds.len()
            {
                return Err(Error::Configuration(
                    "duplicate credential or invalid credential world slots",
                ));
            }
            CredentialGrant::new(
                &credential.token,
                credential.kind,
                [],
                credential.capabilities.iter().copied(),
            )?;
        }
        Ok(())
    }
}

fn read_bounded(path: &Path, max: usize) -> Result<Vec<u8>, Error> {
    let limit = max
        .checked_add(1)
        .ok_or(Error::Configuration("input size limit overflow"))?;
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(Error::Configuration(
            "configuration or schema input exceeds byte limit",
        ));
    }
    Ok(bytes)
}
fn config(path: &Path) -> Result<Config, Error> {
    let bytes = read_bounded(path, CONFIG_BYTES)?;
    let config: Config = serde_json::from_slice(&bytes).map_err(|_| {
        Error::Configuration("invalid JSON configuration or unknown configuration field")
    })?;
    config.validate()?;
    Ok(config)
}
fn token() -> Result<String, Error> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| Error::Configuration("operating-system entropy unavailable"))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut token = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        token.push(char::from(HEX[usize::from(byte >> 4)]));
        token.push(char::from(HEX[usize::from(byte & 15)]));
    }
    Ok(token)
}
fn initialize(path: &Path, nats: bool) -> Result<(), Error> {
    let mut value = json!({"version":1,"listen":"127.0.0.1:7760","data_dir":"framework-data","worlds":[{"schemas":[]}],"credentials":[
        {"token":token()?,"kind":"native","worlds":[1],"capabilities":["read","write","install-schema","execute","lifecycle","invoke"]},
        {"token":token()?,"kind":"browser","worlds":[1],"capabilities":["read","write","install-schema","lifecycle","invoke"]}
    ],"network":{"allowed_origins":["http://127.0.0.1:8080"]},"checkpoint_interval_ms":5000,"shutdown_timeout_ms":5000});
    if nats {
        value["nats"] = json!({"url":"nats://127.0.0.1:4222","browser_url":"ws://127.0.0.1:9222","service_user":"framework-runtime","service_password":token()?,"issuer_seed":nkeys::KeyPair::new_account().seed().map_err(|_|Error::Configuration("cannot create NATS issuer"))?});
    }
    let bytes = serde_json::to_vec_pretty(&value)
        .map_err(|_| Error::Configuration("cannot encode initial configuration"))?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(&bytes)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    event(
        "configuration_created",
        json!({"path":path.display().to_string(),"credentials":"native and browser tokens are in the configuration file"}),
    );
    Ok(())
}

struct Prepared {
    store: WorldStore,
    blobs: BlobStore,
    checkpoints: CheckpointStore,
}
fn prepare(config: &Config, base: &Path) -> Result<Prepared, Error> {
    let data = base.join(&config.data_dir);
    let checkpoints = CheckpointStore::open(data.join("checkpoints"), config.snapshots)?;
    let restored = checkpoints.recover()?;
    let recovered = restored.is_some();
    let mut store = match restored {
        Some(store) => store,
        None => WorldStore::new()?,
    };
    if recovered && store.worlds().count() != config.worlds.len() {
        return Err(Error::Configuration(
            "recovered world count differs from configured world slots",
        ));
    }
    if !recovered {
        for _ in &config.worlds {
            store.create_world()?;
        }
    }
    let ids: Vec<_> = store.worlds().collect();
    let mut remaining = SCHEMA_BYTES;
    for (world, settings) in ids.iter().zip(&config.worlds) {
        let mut sources = Vec::new();
        let directories = settings
            .schemas
            .iter()
            .map(|path| base.join(path))
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        for path in &settings.schemas {
            let path = base.join(path);
            if path.is_dir() {
                let resolved = framework_schema::read_directory(&path, &directories, remaining)?;
                remaining -= resolved.bytes_read;
                sources.extend(
                    resolved
                        .packages
                        .packages()
                        .iter()
                        .map(|package| package.source().to_owned()),
                );
                continue;
            }
            let bytes = read_bounded(&path, remaining)?;
            remaining -= bytes.len();
            sources.push(
                String::from_utf8(bytes)
                    .map_err(|_| Error::Configuration("schema input is not UTF-8"))?,
            );
        }
        if !sources.is_empty() {
            let inputs: Vec<_> = sources
                .iter()
                .map(|text| SchemaSource {
                    name: "configured schema",
                    text,
                })
                .collect();
            store
                .world_mut(*world)?
                .install_packages(&compile_packages(&inputs)?)?;
        }
    }
    let mut blobs = BlobStore::open(data.join("blobs"), config.blobs)?;
    for world in &ids {
        blobs.restore_world(store.world(*world)?)?;
    }
    event(
        "recovery",
        json!({"recovered":recovered,"generation":checkpoints.generation(),"rejected_generations":checkpoints.rejected_generations(),"worlds":ids.len()}),
    );
    Ok(Prepared {
        store,
        blobs,
        checkpoints,
    })
}

pub fn event(name: &str, fields: serde_json::Value) {
    eprintln!("{}", json!({"event":name,"fields":fields}));
}

fn health(closing: bool, status: &PersistenceStatus) -> (StatusCode, Json<serde_json::Value>) {
    let healthy = !closing && status.last_error.is_none();
    let code = if healthy {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        code,
        Json(json!({
            "status": if healthy { "ready" } else { "unhealthy" },
            "checkpoint_generation": status.generation,
            "checkpoint_failed": status.last_error.is_some()
        })),
    )
}
type Shutdown = Pin<Box<dyn Future<Output = Result<(), Error>> + Send>>;
fn shutdown_signal(stdin: bool) -> Result<Shutdown, Error> {
    if stdin {
        // A console read cannot be cancelled. Keep it outside Tokio's blocking
        // pool so runtime shutdown never waits for a supervisor to close stdin.
        let (sender, receiver) = oneshot::channel();
        std::thread::Builder::new()
            .name("shutdown-stdin".into())
            .spawn(move || {
                let result = (|| {
                    let mut line = Vec::new();
                    BufReader::new(std::io::stdin().take(1025)).read_until(b'\n', &mut line)?;
                    if line.len() > 1024 {
                        return Err(Error::Configuration("shutdown stdin line exceeds limit"));
                    }
                    Ok(())
                })();
                let _ = sender.send(result);
            })?;
        return Ok(Box::pin(async move {
            receiver.await.map_err(|_| Error::Worker)?
        }));
    }
    // Register before publishing readiness, so an immediate signal cannot bypass
    // graceful shutdown. Stdin mode is separate because console reads cannot be cancelled.
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let mut interrupt =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        Ok(Box::pin(async move {
            tokio::select! { _=interrupt.recv()=>Ok(()), _=term.recv()=>Ok(()) }
        }))
    }
    #[cfg(windows)]
    {
        let mut interrupt = tokio::signal::windows::ctrl_c()?;
        let mut close = tokio::signal::windows::ctrl_break()?;
        Ok(Box::pin(async move {
            tokio::select! { _=interrupt.recv()=>Ok(()), _=close.recv()=>Ok(()) }
        }))
    }
}

async fn serve(config: Config, base: PathBuf, stdin: bool) -> Result<(), Error> {
    let mut shutdown = shutdown_signal(stdin)?;
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    let address = listener.local_addr()?;
    let (config, prepared) =
        tokio::task::spawn_blocking(move || prepare(&config, &base).map(|p| (config, p)))
            .await
            .map_err(|_| Error::Worker)??;
    let worlds: Vec<_> = prepared.store.worlds().collect();
    let mut grants = Vec::new();
    for credential in &config.credentials {
        grants.push(CredentialGrant::new(
            &credential.token,
            credential.kind,
            credential.worlds.iter().map(|id| worlds[*id as usize - 1]),
            credential.capabilities.iter().copied(),
        )?);
    }
    let server = Server::with_blobs(prepared.store, prepared.blobs, grants, config.network)?;
    let nats = crate::network::nats::Transport::start(
        &server,
        config
            .nats
            .ok_or(Error::Configuration("NATS configuration required"))?,
    )
    .await?;
    let mut nats_status = nats.status();
    let persistence = server.start_persistence(
        prepared.checkpoints,
        Duration::from_millis(config.checkpoint_interval_ms),
    )?;
    if let Err(error) = persistence.checkpoint_now().await {
        server.shutdown();
        persistence.stop().await;
        return Err(error.into());
    }
    let mut progress = persistence.status();
    let monitor = tokio::spawn(async move {
        while progress.changed().await.is_ok() {
            let status: PersistenceStatus = progress.borrow_and_update().clone();
            event(
                "checkpoint",
                json!({"generation":status.generation,"error":status.last_error}),
            );
        }
    });
    let closing = Arc::new(AtomicBool::new(false));
    let health_closing = closing.clone();
    let health_progress = persistence.status();
    let router = server.http_router().merge(nats.router()).route(
        "/health",
        get(move || {
            let closing = health_closing.load(Ordering::Acquire);
            let status = health_progress.borrow().clone();
            async move { health(closing, &status) }
        }),
    );
    let (stop, stopping) = oneshot::channel();
    let mut serving = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopping.await;
            })
            .await
    });
    println!("http://{address}/v2/sessions");
    std::io::stdout().flush()?;
    event(
        "ready",
        json!({"listen":address.to_string(),"health":format!("http://{address}/health"),"worlds":worlds.len()}),
    );
    let (finished, mut failure) = tokio::select! {
        result=&mut shutdown=>(false,result.err()),
        result=&mut serving=>(true,Some(match result {Ok(Err(e))=>Error::Io(e),_=>Error::Configuration("network listener stopped unexpectedly")})),
        _=async { if !*nats_status.borrow() { let _ = nats_status.changed().await; } } => (false,Some(Error::Configuration("NATS connection lost; sessions retired"))),
    };
    event("shutdown_started", json!({}));
    closing.store(true, Ordering::Release);
    server.shutdown();
    let _ = stop.send(());
    if !finished {
        match timeout(
            Duration::from_millis(config.shutdown_timeout_ms),
            &mut serving,
        )
        .await
        {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(e))) => failure = Some(Error::Io(e)),
            Ok(Err(_)) => failure = Some(Error::Worker),
            Err(_) => {
                serving.abort();
                let _ = serving.await;
                event("network_drain_timeout", json!({}));
            }
        }
    }
    let final_checkpoint = persistence.checkpoint_now().await;
    persistence.stop().await;
    monitor.abort();
    let _ = monitor.await;
    let generation = final_checkpoint?;
    event("shutdown_complete", json!({"generation":generation}));
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(())
}

pub async fn main(args: Vec<OsString>) -> Result<(), Error> {
    let mut path = PathBuf::from("runtime.local.json");
    let mut command = None;
    let mut broker_config = false;
    let mut initialize_nats = false;
    let mut stdin = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(());
            }
            Some("init" | "init-nats" | "serve" | "nats-config") => {
                broker_config = arg == "nats-config";
                initialize_nats = arg == "init-nats" || arg == "init";
                if command.replace(arg == "init" || initialize_nats).is_some() {
                    return Err(Error::Configuration("supply only one runtime command"));
                }
            }
            Some("--shutdown-stdin") => stdin = true,
            Some("--config") => {
                path = PathBuf::from(
                    args.next()
                        .ok_or(Error::Configuration("--config requires a file path"))?,
                )
            }
            _ => return Err(Error::Configuration("unknown runtime argument; use --help")),
        }
    }
    if command.unwrap_or(false) {
        if stdin {
            return Err(Error::Configuration(
                "--shutdown-stdin applies only to serve",
            ));
        }
        return initialize(&path, initialize_nats);
    }
    let settings = config(&path)?;
    if broker_config {
        let nats = settings
            .nats
            .as_ref()
            .ok_or(Error::Configuration("NATS is not configured"))?;
        println!(
            "{}",
            crate::network::nats::broker_config(nats, &settings.network)?
        );
        return Ok(());
    }
    let path = std::fs::canonicalize(path)?;
    let base = path
        .parent()
        .ok_or(Error::Configuration(
            "configuration has no parent directory",
        ))?
        .to_path_buf();
    serve(settings, base, stdin).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_contract_reports_checkpoint_failure_and_recovery_without_private_details() {
        let mut status = PersistenceStatus {
            generation: Some(7),
            ..Default::default()
        };
        let (code, Json(body)) = health(false, &status);
        assert_eq!(code, StatusCode::OK);
        assert_eq!(
            body,
            json!({"status":"ready","checkpoint_generation":7,"checkpoint_failed":false})
        );
        status.last_error = Some("private-storage-path".into());
        let (code, Json(body)) = health(false, &status);
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body,
            json!({"status":"unhealthy","checkpoint_generation":7,"checkpoint_failed":true})
        );
        assert!(!body.to_string().contains("private-storage-path"));
        status.last_error = None;
        assert_eq!(health(false, &status).0, StatusCode::OK);
        assert_eq!(health(true, &status).0, StatusCode::SERVICE_UNAVAILABLE);
    }
}
