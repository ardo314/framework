//! Temporary finite operation bodies. No schema type or durable identity is introduced.
#[cfg(test)]
mod tests;
use crate::{
    Capability, PeerError, ServerConfig,
    protocol::{self, Envelope, Kind, Protocol, ProtocolError, bytes, op, primitive, tuple, types},
    state::Host,
};
use axum::{
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use framework_runtime_core::Value;
use futures_util::{StreamExt, stream};
use http_body_util::{BodyExt, Full};
use hyper::{Request, client::conn::http1};
use hyper_util::rt::TokioIo;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    time::timeout,
};

const CHUNK: usize = 64 * 1024;
const SESSION: &str = "x-framework-session";
const HASH: &str = "x-framework-sha256";
const WORLD: &str = "x-framework-world";
const OPERATION: &str = "x-framework-operation";
const KIND: &str = "x-framework-kind";
const ID: &str = "x-framework-id";

pub(crate) async fn cors(
    State(host): State<Arc<Host>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let origin = if request.uri().path().starts_with("/v1/transfers/")
        || request.uri().path().starts_with("/v1/blobs/")
    {
        request.headers().get("origin").cloned()
    } else {
        None
    };
    if let Some(origin) = &origin {
        if origin
            .to_str()
            .ok()
            .is_none_or(|o| host.config.allowed_origins.iter().all(|a| a != o))
        {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let mut response = next.run(request).await;
    if let Some(origin) = origin {
        let headers = response.headers_mut();
        headers.insert("access-control-allow-origin", origin);
        headers.insert("vary", axum::http::HeaderValue::from_static("Origin"));
        headers.insert(
            "access-control-allow-methods",
            axum::http::HeaderValue::from_static("GET, PUT, POST, DELETE, OPTIONS"),
        );
        headers.insert("access-control-allow-headers", axum::http::HeaderValue::from_static("content-type, range, x-framework-session, x-framework-sha256, x-framework-world, x-framework-operation, x-framework-kind, x-framework-id, x-framework-blob-length, x-framework-offset"));
        headers.insert(
            "access-control-expose-headers",
            axum::http::HeaderValue::from_static(
                "content-length, content-range, accept-ranges, x-framework-sha256",
            ),
        );
    }
    response
}

pub(crate) fn external(envelope: &Envelope, threshold: usize) -> bool {
    envelope.body.len() > threshold && allowed(envelope)
}
fn allowed(envelope: &Envelope) -> bool {
    matches!(
        (envelope.operation, envelope.kind),
        (op::INVOKE, Kind::Request | Kind::Reply) | (op::DISPATCH, Kind::Request | Kind::Reply)
    ) && envelope.world.is_some()
        && envelope.id != 0
}
fn failure() -> ProtocolError {
    ProtocolError::new(
        "transfer_invalid",
        "temporary transfer missing, expired or not authorized",
    )
}
pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|b| {
            [
                DIGITS[(b >> 4) as usize] as char,
                DIGITS[(b & 15) as usize] as char,
            ]
        })
        .collect()
}
pub(crate) fn unhex(value: &str, len: usize) -> Result<Vec<u8>, ProtocolError> {
    if value.len() != len * 2 {
        return Err(failure());
    }
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|p| {
            fn digit(b: u8) -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    _ => None,
                }
            }
            Ok(digit(p[0]).ok_or_else(failure)? * 16 + digit(p[1]).ok_or_else(failure)?)
        })
        .collect()
}
fn token() -> Result<Vec<u8>, ProtocolError> {
    let mut value = vec![0; 24];
    getrandom::fill(&mut value).map_err(|_| failure())?;
    Ok(value)
}
fn shape() -> framework_schema::ValueType {
    types(vec![bytes(), primitive("u64")])
}
fn reference(envelope: &mut Envelope, token: Vec<u8>, len: usize) -> Result<(), ProtocolError> {
    envelope.operation |= protocol::BULK_BIT;
    envelope.body = Protocol::new(4096)?.encode_body(
        &shape(),
        &tuple(vec![Value::Bytes(token), Value::U64(len as u64)]),
    )?;
    Ok(())
}
pub(crate) fn descriptor(
    envelope: &Envelope,
    max: usize,
) -> Result<(Vec<u8>, usize), ProtocolError> {
    if envelope.operation & protocol::BULK_BIT == 0 {
        return Err(failure());
    }
    let mut v = protocol::into_tuple(Protocol::new(4096)?.decode_body(&shape(), &envelope.body)?)?
        .into_iter();
    let token = protocol::bytes_value(v.next())?;
    let len = usize::try_from(protocol::u64_value(v.next())?).map_err(|_| failure())?;
    if token.len() != 24 || len == 0 || len > max {
        return Err(failure());
    }
    Ok((token, len))
}

pub(crate) struct Reservation {
    _slot: OwnedSemaphorePermit,
    _bytes: OwnedSemaphorePermit,
}
struct TransferChunk {
    data: Bytes,
    _reservation: Arc<Reservation>,
}
impl AsRef<[u8]> for TransferChunk {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}
#[derive(Clone, PartialEq, Eq)]
struct Binding {
    session: Vec<u8>,
    world: Option<u64>,
    operation: u16,
    kind: Kind,
    id: u64,
}
impl Binding {
    fn new(session: &[u8], e: &Envelope) -> Self {
        Self {
            session: session.into(),
            world: e.world,
            operation: e.operation,
            kind: e.kind,
            id: e.id,
        }
    }
}
struct Transfer {
    binding: Binding,
    data: Bytes,
    digest: Option<String>,
    expires: Instant,
    live: watch::Receiver<bool>,
    _reservation: Arc<Reservation>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}
struct Active {
    token: Vec<u8>,
    binding: Binding,
    cancelled: std::sync::Weak<std::sync::atomic::AtomicBool>,
}
struct Uploading {
    session: Vec<u8>,
    cancel: watch::Sender<bool>,
}
pub(crate) struct Transfers {
    entries: Mutex<BTreeMap<Vec<u8>, Transfer>>,
    active: Mutex<Vec<Active>>,
    inflight: Mutex<BTreeMap<Vec<u8>, Uploading>>,
    slots: Arc<Semaphore>,
    bytes: Arc<Semaphore>,
    max: usize,
    ttl: Duration,
}
impl Transfers {
    pub fn new(c: &ServerConfig) -> Self {
        Self {
            entries: Mutex::new(BTreeMap::new()),
            active: Mutex::new(Vec::new()),
            inflight: Mutex::new(BTreeMap::new()),
            slots: Arc::new(Semaphore::new(c.max_transfers)),
            bytes: Arc::new(Semaphore::new(c.bulk_total_bytes)),
            max: c.max_bulk_bytes,
            ttl: c.transfer_ttl,
        }
    }
    fn reserve(&self, len: usize) -> Result<Arc<Reservation>, ProtocolError> {
        if len == 0 || len > self.max {
            return Err(failure());
        }
        Ok(Arc::new(Reservation {
            _slot: self
                .slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| failure())?,
            _bytes: self
                .bytes
                .clone()
                .try_acquire_many_owned(u32::try_from(len).map_err(|_| failure())?)
                .map_err(|_| failure())?,
        }))
    }
    pub fn cleanup(&self) {
        if let Ok(mut active) = self.active.lock() {
            active.retain(|a| a.cancelled.strong_count() > 0);
        }
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, t| t.expires > Instant::now() && !*t.live.borrow());
        }
    }
    pub fn disconnected(&self, session: &[u8]) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, t| t.binding.session != session);
        }
    }
    pub fn cancel(&self, session: &[u8], world: Option<u64>, id: u64) {
        if let Ok(active) = self.active.lock() {
            for a in active.iter() {
                let b = &a.binding;
                if b.session == session && b.world == world && b.id == id {
                    if let Some(c) = a.cancelled.upgrade() {
                        c.store(true, std::sync::atomic::Ordering::Release);
                    }
                }
            }
        }
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, t| {
                !(t.binding.session == session && t.binding.world == world && t.binding.id == id)
            });
        }
    }
    pub fn outgoing(
        &self,
        session: &[u8],
        live: watch::Receiver<bool>,
        envelope: &mut Envelope,
    ) -> Result<(), ProtocolError> {
        self.outgoing_until(session, live, envelope, Instant::now() + self.ttl)
    }
    pub fn outgoing_until(
        &self,
        session: &[u8],
        live: watch::Receiver<bool>,
        envelope: &mut Envelope,
        deadline: Instant,
    ) -> Result<(), ProtocolError> {
        self.cleanup();
        let reservation = self.reserve(envelope.body.len())?;
        let token = token()?;
        let len = envelope.body.len();
        let transfer = Transfer {
            binding: Binding::new(session, envelope),
            data: std::mem::take(&mut envelope.body).into(),
            digest: None,
            expires: deadline.min(Instant::now() + self.ttl),
            live,
            _reservation: reservation,
            cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        self.active.lock().map_err(|_| failure())?.push(Active {
            token: token.clone(),
            binding: transfer.binding.clone(),
            cancelled: Arc::downgrade(&transfer.cancelled),
        });
        self.entries
            .lock()
            .map_err(|_| failure())?
            .insert(token.clone(), transfer);
        reference(envelope, token, len)
    }
    pub fn incoming(
        &self,
        session: &[u8],
        envelope: &mut Envelope,
    ) -> Result<Arc<Reservation>, ProtocolError> {
        let (token, len) = descriptor(envelope, self.max)?;
        let mut original = envelope.clone();
        original.operation &= !protocol::BULK_BIT;
        if !allowed(&original) {
            return Err(failure());
        }
        let binding = Binding::new(session, &original);
        let mut entries = self.entries.lock().map_err(|_| failure())?;
        let t = entries.get(&token).ok_or_else(failure)?;
        // Upload preparation precedes client request ID allocation. Its unique token is
        // consumed by exactly one matching operation; server downloads bind exact IDs.
        let mut expected = binding;
        expected.id = 0;
        if t.binding != expected
            || t.data.len() != len
            || t.expires <= Instant::now()
            || *t.live.borrow()
        {
            return Err(failure());
        }
        let t = entries.remove(&token).ok_or_else(failure)?;
        drop(entries);
        envelope.operation = original.operation;
        envelope.body = t.data.into();
        Ok(t._reservation)
    }
}

struct UploadAdmission {
    transfers: Arc<Transfers>,
    key: Vec<u8>,
}
impl Drop for UploadAdmission {
    fn drop(&mut self) {
        if let Ok(mut inflight) = self.transfers.inflight.lock() {
            inflight.remove(&self.key);
        }
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, StatusCode> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)
}
pub(crate) fn authenticate(
    host: &Host,
    headers: &HeaderMap,
) -> Result<(Vec<u8>, watch::Receiver<bool>), StatusCode> {
    if host.closing.load(std::sync::atomic::Ordering::Acquire) {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let id = unhex(header(headers, SESSION)?, 24).map_err(|_| StatusCode::UNAUTHORIZED)?;
    let state = host
        .state
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let session = state
        .sessions
        .get(&id)
        .filter(|s| s.bulk)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    // Apply the same Origin boundary as the WebSocket; HTTP cannot broaden it.
    if let Some(origin) = headers.get("origin") {
        if origin
            .to_str()
            .ok()
            .is_none_or(|o| host.config.allowed_origins.iter().all(|a| a != o))
        {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok((id, session.kill.subscribe()))
}
pub(crate) async fn upload(
    State(host): State<Arc<Host>>,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    match upload_inner(host, key, headers, body).await {
        Ok(()) => StatusCode::CREATED.into_response(),
        Err(status) => status.into_response(),
    }
}
async fn upload_inner(
    host: Arc<Host>,
    key: String,
    headers: HeaderMap,
    body: Body,
) -> Result<(), StatusCode> {
    let (session, mut live) = authenticate(&host, &headers)?;
    let token = unhex(&key, 24).map_err(|_| StatusCode::BAD_REQUEST)?;
    let len: usize = header(&headers, "content-length")?
        .parse()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let digest = header(&headers, HASH)?.to_owned();
    unhex(&digest, 32).map_err(|_| StatusCode::BAD_REQUEST)?;
    let world: u64 = header(&headers, WORLD)?
        .parse()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let operation: u16 = header(&headers, OPERATION)?
        .parse()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let kind = match header(&headers, KIND)? {
        "0" => Kind::Request,
        "1" => Kind::Reply,
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    if !matches!(
        (operation, kind),
        (op::INVOKE, Kind::Request) | (op::DISPATCH, Kind::Reply)
    ) {
        return Err(StatusCode::FORBIDDEN);
    }
    {
        let state = host
            .state
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let s = state
            .sessions
            .get(&session)
            .ok_or(StatusCode::UNAUTHORIZED)?;
        if !s.worlds.contains(&world)
            || s.require(if operation == op::INVOKE {
                Capability::Invoke
            } else {
                Capability::Execute
            })
            .is_err()
        {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    host.transfers.cleanup();
    let reservation = host
        .transfers
        .reserve(len)
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let (withdraw, mut withdrawn) = watch::channel(false);
    {
        let mut inflight = host
            .transfers
            .inflight
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        if inflight.contains_key(&token) {
            return Err(StatusCode::CONFLICT);
        }
        inflight.insert(
            token.clone(),
            Uploading {
                session: session.clone(),
                cancel: withdraw,
            },
        );
    }
    let _admission = UploadAdmission {
        transfers: host.transfers.clone(),
        key: token.clone(),
    };
    let work = async {
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
        let mut hash = Sha256::new();
        let mut chunks = body.into_data_stream();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|_| StatusCode::BAD_REQUEST)?;
            if chunk.len() > len.saturating_sub(data.len()) {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            hash.update(&chunk);
            data.extend_from_slice(&chunk);
        }
        if data.len() != len || hex(&hash.finalize()) != digest {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        Ok(data)
    };
    let data = tokio::select! {
        _ = live.changed() => return Err(StatusCode::GONE),
        _ = withdrawn.changed() => return Err(StatusCode::GONE),
        result = timeout(host.config.transfer_ttl, work) => result.map_err(|_| StatusCode::REQUEST_TIMEOUT)??,
    };
    let mut entries = host
        .transfers
        .entries
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if *live.borrow() || *withdrawn.borrow() {
        return Err(StatusCode::GONE);
    }
    if entries.contains_key(&token) {
        return Err(StatusCode::CONFLICT);
    }
    entries.insert(
        token,
        Transfer {
            binding: Binding {
                session,
                world: Some(world),
                operation,
                kind,
                id: 0,
            },
            data: data.into(),
            digest: Some(digest),
            expires: Instant::now() + host.config.transfer_ttl,
            live,
            _reservation: reservation,
            cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        },
    );
    Ok(())
}
pub(crate) async fn download(
    State(host): State<Arc<Host>>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Response {
    match download_inner(host, key, headers).await {
        Ok(response) => response,
        Err(status) => status.into_response(),
    }
}
pub(crate) async fn withdraw(
    State(host): State<Arc<Host>>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = (|| {
        let (session, _) = authenticate(&host, &headers)?;
        let token = unhex(&key, 24).map_err(|_| StatusCode::BAD_REQUEST)?;
        {
            let inflight = host
                .transfers
                .inflight
                .lock()
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            if let Some(upload) = inflight.get(&token) {
                if upload.session == session {
                    upload.cancel.send_replace(true);
                }
            }
        }
        {
            let active = host
                .transfers
                .active
                .lock()
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            for a in active.iter() {
                if a.token == token && a.binding.session == session {
                    if let Some(cancel) = a.cancelled.upgrade() {
                        cancel.store(true, std::sync::atomic::Ordering::Release);
                    }
                }
            }
        }
        let mut entries = host
            .transfers
            .entries
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        if entries
            .get(&token)
            .is_some_and(|t| t.binding.session == session)
        {
            entries.remove(&token);
        }
        Ok::<_, StatusCode>(())
    })();
    result.map_or_else(IntoResponse::into_response, |_| {
        StatusCode::NO_CONTENT.into_response()
    })
}
async fn download_inner(
    host: Arc<Host>,
    key: String,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let (session, _) = authenticate(&host, &headers)?;
    let token = unhex(&key, 24).map_err(|_| StatusCode::BAD_REQUEST)?;
    let transfer = {
        let mut entries = host
            .transfers
            .entries
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let t = entries.get(&token).ok_or(StatusCode::NOT_FOUND)?;
        if t.binding.session != session
            || t.binding.id == 0
            || t.expires <= Instant::now()
            || *t.live.borrow()
        {
            return Err(StatusCode::NOT_FOUND);
        }
        if header(&headers, WORLD)?.parse::<u64>().ok() != t.binding.world
            || header(&headers, OPERATION)?.parse::<u16>().ok() != Some(t.binding.operation)
            || header(&headers, KIND)?.parse::<u8>().ok() != Some(t.binding.kind as u8)
            || header(&headers, ID)?.parse::<u64>().ok() != Some(t.binding.id)
        {
            return Err(StatusCode::NOT_FOUND);
        }
        entries.remove(&token).ok_or(StatusCode::NOT_FOUND)?
    };
    let len = transfer.data.len();
    let digest = match &transfer.digest {
        Some(digest) => digest.clone(),
        None => {
            let data = transfer.data.clone();
            let reservation = transfer._reservation.clone();
            tokio::task::spawn_blocking(move || {
                let _reservation = reservation;
                hex(&Sha256::digest(&data))
            })
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        }
    };
    // The quota remains owned by the body stream until its consumer finishes or disconnects.
    let chunks = stream::unfold((transfer, 0), |(transfer, offset)| async move {
        if offset == transfer.data.len()
            || *transfer.live.borrow()
            || transfer.expires <= Instant::now()
            || transfer
                .cancelled
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        let end = (offset + CHUNK).min(transfer.data.len());
        // Hyper may retain a yielded frame after polling the stream to completion.
        // Keep its backing allocation charged until that last frame is released.
        let chunk = Bytes::from_owner(TransferChunk {
            data: transfer.data.slice(offset..end),
            _reservation: transfer._reservation.clone(),
        });
        Some((Ok::<_, std::io::Error>(chunk), (transfer, end)))
    });
    Response::builder()
        .header("content-length", len)
        .header(HASH, digest)
        .body(Body::from_stream(chunks))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

mod client;
pub(crate) use client::{Client, Withdrawal};
