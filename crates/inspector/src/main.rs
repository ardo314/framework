//! A static application host. All world authority stays at the configured runtime.
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{0}")]
    Arguments(&'static str),
    #[error("asset I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("asset limits exceeded")]
    Limits,
}
struct Asset {
    data: Vec<u8>,
    mime: &'static str,
}
type Assets = BTreeMap<String, Asset>;
fn add(assets: &mut Assets, url: String, path: &Path, mime: &'static str) -> Result<(), Error> {
    if std::fs::metadata(path)?.len() > 4 * 1024 * 1024 {
        return Err(Error::Limits);
    }
    let data = std::fs::read(path)?;
    if assets.len() >= 128
        || data.len() > 4 * 1024 * 1024
        || assets.values().map(|a| a.data.len()).sum::<usize>() + data.len() > 8 * 1024 * 1024
    {
        return Err(Error::Limits);
    }
    assets.insert(url, Asset { data, mime });
    Ok(())
}
fn modules(assets: &mut Assets, directory: &Path, prefix: &str) -> Result<(), Error> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".js") else {
            continue;
        };
        if stem == "node"
            || stem.is_empty()
            || !stem
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            continue;
        }
        if entry.file_type()?.is_file() || entry.file_type()?.is_symlink() {
            add(
                assets,
                format!("{prefix}/{name}"),
                &entry.path(),
                "text/javascript; charset=utf-8",
            )?;
        }
    }
    Ok(())
}
async fn asset(State(assets): State<Arc<Assets>>, uri: Uri) -> Response {
    let Some(asset) = assets.get(uri.path()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut response = Body::from(asset.data.clone()).into_response();
    let headers = response.headers_mut();
    headers.insert("content-type", HeaderValue::from_static(asset.mime));
    headers.insert("cache-control", HeaderValue::from_static("no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    response
}
#[tokio::main]
async fn main() -> Result<(), Error> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps/inspector");
    let mut assets_root = root.clone();
    let mut sdk = root.join("node_modules/@framework/world-sdk/dist");
    let mut listen: SocketAddr = "127.0.0.1:8080"
        .parse()
        .map_err(|_| Error::Arguments("invalid default address"))?;
    let mut arguments = std::env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.to_str() {
            Some("--assets") => {
                assets_root = arguments
                    .next()
                    .map(PathBuf::from)
                    .ok_or(Error::Arguments("--assets requires an inspector directory"))?
            }
            Some("--sdk") => {
                sdk = arguments.next().map(PathBuf::from).ok_or(Error::Arguments(
                    "--sdk requires the built SDK dist directory",
                ))?
            }
            Some("--listen") => {
                listen = arguments
                    .next()
                    .and_then(|v| v.to_str().and_then(|s| s.parse().ok()))
                    .ok_or(Error::Arguments("--listen requires an IP:port address"))?
            }
            Some("--help") => {
                println!(
                    "framework-inspector [--listen 127.0.0.1:8080] [--assets apps/inspector] [--sdk SDK_DIST]"
                );
                return Ok(());
            }
            _ => return Err(Error::Arguments("unknown argument; use --help")),
        }
    }
    let mut assets = Assets::new();
    add(
        &mut assets,
        "/".into(),
        &assets_root.join("public/index.html"),
        "text/html; charset=utf-8",
    )?;
    add(
        &mut assets,
        "/styles.css".into(),
        &assets_root.join("public/styles.css"),
        "text/css; charset=utf-8",
    )?;
    modules(&mut assets, &assets_root.join("dist"), "/app")?;
    modules(&mut assets, &sdk, "/sdk")?;
    if !assets.contains_key("/app/main.js") || !assets.contains_key("/sdk/index.js") {
        return Err(Error::Arguments(
            "build the TypeScript SDK and inspector before starting",
        ));
    }
    let listener = tokio::net::TcpListener::bind(listen).await?;
    println!("http://{}", listener.local_addr()?);
    let router = Router::new()
        .route("/", get(asset))
        .route("/{*path}", get(asset))
        .with_state(Arc::new(assets));
    axum::serve(listener, router).await?;
    Ok(())
}
