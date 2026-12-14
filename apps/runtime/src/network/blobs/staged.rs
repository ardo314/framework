//! Sequential browser-compatible chunks. Staging is bound to one live session; no resume.
use super::*;
use std::sync::Mutex;
use tokio::sync::{oneshot, watch};

#[derive(Default)]
pub(crate) struct Uploads(Mutex<Option<Stage>>);
struct Stage {
    tag: Arc<()>,
    token: Vec<u8>,
    session: Vec<u8>,
    handle: u64,
    digest: String,
    offset: u64,
    busy: bool,
    expires: tokio::time::Instant,
    send: mpsc::Sender<Command>,
    done: watch::Sender<bool>,
}
enum Command {
    Chunk(Vec<u8>, oneshot::Sender<HttpResult<()>>),
    Finish(oneshot::Sender<HttpResult<()>>),
}
struct Lease {
    host: Arc<Host>,
    tag: Arc<()>,
    armed: bool,
    ended: watch::Receiver<bool>,
    expires: tokio::time::Instant,
}
fn retire(host: &Host, tag: &Arc<()>) {
    if let Ok(mut active) = host.blob_uploads.0.lock() {
        if active.as_ref().is_some_and(|s| Arc::ptr_eq(&s.tag, tag)) {
            if let Some(stage) = active.take() {
                let _ = stage.done.send(true);
            }
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if self.armed {
            retire(&self.host, &self.tag);
        }
    }
}
fn number(headers: &HeaderMap, name: &str) -> HttpResult<u64> {
    let value = headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?;
    if value.is_empty() || value.len() > 20 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(StatusCode::BAD_REQUEST);
    }
    value.parse().map_err(|_| StatusCode::BAD_REQUEST)
}
fn status(result: HttpResult<()>, success: StatusCode) -> Response {
    result.map_or_else(IntoResponse::into_response, |()| success.into_response())
}

pub(crate) async fn begin(
    State(host): State<Arc<Host>>,
    Path((handle, digest, token)): Path<(u64, String, String)>,
    headers: HeaderMap,
) -> Response {
    status(
        begin_inner(host, handle, digest, token, headers).await,
        StatusCode::CREATED,
    )
}
async fn begin_inner(
    host: Arc<Host>,
    handle: u64,
    digest: String,
    token: String,
    headers: HeaderMap,
) -> HttpResult<()> {
    let (session, world, reference, mut live) =
        authorize(&host, &headers, handle, &digest, Capability::Write)?;
    let length = number(&headers, "x-framework-blob-length")?;
    let token = bulk::unhex(&token, 24).map_err(|_| StatusCode::BAD_REQUEST)?;
    let key = reference
        .key()
        .try_into()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let store = host.blobs.clone().ok_or(StatusCode::NOT_IMPLEMENTED)?;
    let expires = tokio::time::Instant::now() + host.config.transfer_ttl;
    let tag = Arc::new(());
    let (send, mut receive) = mpsc::channel(1);
    let (done, mut completed) = watch::channel(false);
    {
        let mut active = host
            .blob_uploads
            .0
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        if let Some(stage) = active.as_ref() {
            return Err(if stage.session == session && stage.token == token {
                StatusCode::CONFLICT
            } else {
                StatusCode::TOO_MANY_REQUESTS
            });
        }
        *active = Some(Stage {
            tag: tag.clone(),
            token,
            session,
            handle,
            digest,
            offset: 0,
            busy: false,
            expires,
            send,
            done,
        });
    }
    let mut lease = Lease {
        host: host.clone(),
        tag: tag.clone(),
        armed: true,
        ended: completed.clone(),
        expires,
    };
    // The supervisor releases the channel on expiry/disconnect even when no HTTP request is active.
    let supervisor = host.clone();
    let mut shutdown = host.shutdown.subscribe();
    tokio::spawn(async move {
        tokio::select! { _ = tokio::time::sleep_until(expires) => {}, _ = live.changed() => {}, _ = shutdown.changed() => {}, _ = completed.changed() => {} }
        retire(&supervisor, &tag);
    });
    let (ready, admitted) = oneshot::channel::<HttpResult<()>>();
    tokio::task::spawn_blocking(move || {
        let mut store = match store.try_lock() {
            Ok(store) => store,
            Err(_) => {
                let _ = ready.send(Err(StatusCode::TOO_MANY_REQUESTS));
                return;
            }
        };
        let mut upload = match store.begin_upload(world, length, key) {
            Ok(upload) => upload,
            Err(failure) => {
                let _ = ready.send(Err(error(failure)));
                return;
            }
        };
        if ready.send(Ok(())).is_err() {
            return;
        }
        while let Some(command) = receive.blocking_recv() {
            match command {
                Command::Chunk(bytes, reply) => {
                    let result = upload.write_chunk(&bytes).map_err(error);
                    let failed = result.is_err();
                    let _ = reply.send(result);
                    if failed {
                        break;
                    }
                }
                Command::Finish(reply) => {
                    let _ = reply.send(upload.finish().map(|_| ()).map_err(error));
                    return;
                }
            }
        }
    });
    admitted
        .await
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)??;
    // Do not resurrect an expired/aborted stage if admission completed late.
    let active = host
        .blob_uploads
        .0
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if !active
        .as_ref()
        .is_some_and(|s| Arc::ptr_eq(&s.tag, &lease.tag))
    {
        return Err(StatusCode::GONE);
    }
    lease.armed = false;
    Ok(())
}

fn acquire(
    host: Arc<Host>,
    handle: u64,
    digest: &str,
    token: &str,
    headers: &HeaderMap,
) -> HttpResult<(Lease, mpsc::Sender<Command>, u64)> {
    let (session, _, _, _) = authorize(&host, headers, handle, digest, Capability::Write)?;
    let token = bulk::unhex(token, 24).map_err(|_| StatusCode::BAD_REQUEST)?;
    let mut active = host
        .blob_uploads
        .0
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let stage = active
        .as_mut()
        .filter(|s| {
            s.session == session && s.handle == handle && s.digest == digest && s.token == token
        })
        .ok_or(StatusCode::NOT_FOUND)?;
    if tokio::time::Instant::now() >= stage.expires {
        let tag = stage.tag.clone();
        drop(active);
        retire(&host, &tag);
        return Err(StatusCode::GONE);
    }
    if stage.busy {
        return Err(StatusCode::CONFLICT);
    }
    stage.busy = true;
    Ok((
        Lease {
            host: host.clone(),
            tag: stage.tag.clone(),
            armed: true,
            ended: stage.done.subscribe(),
            expires: stage.expires,
        },
        stage.send.clone(),
        stage.offset,
    ))
}
pub(crate) async fn append(
    State(host): State<Arc<Host>>,
    Path((handle, digest, token)): Path<(u64, String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    status(
        append_inner(host, handle, digest, token, headers, body).await,
        StatusCode::NO_CONTENT,
    )
}
async fn append_inner(
    host: Arc<Host>,
    handle: u64,
    digest: String,
    token: String,
    headers: HeaderMap,
    body: Body,
) -> HttpResult<()> {
    let (mut lease, send, offset) = acquire(host.clone(), handle, &digest, &token, &headers)?;
    if number(&headers, "x-framework-offset")? != offset {
        return Err(StatusCode::CONFLICT);
    }
    let length = number(&headers, "content-length")?;
    if length == 0 || length > CHUNK as u64 {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let bytes = tokio::select! {
        result = tokio::time::timeout(host.config.transfer_ttl, axum::body::to_bytes(body, CHUNK)) => result.map_err(|_| StatusCode::REQUEST_TIMEOUT)?.map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?,
        _ = lease.ended.changed() => return Err(StatusCode::GONE),
    };
    if bytes.len() as u64 != length {
        return Err(StatusCode::BAD_REQUEST);
    }
    authorize(&host, &headers, handle, &digest, Capability::Write)?;
    if tokio::time::Instant::now() >= lease.expires {
        return Err(StatusCode::GONE);
    }
    let (reply, result) = oneshot::channel();
    send.send(Command::Chunk(bytes.to_vec(), reply))
        .await
        .map_err(|_| StatusCode::GONE)?;
    result.await.map_err(|_| StatusCode::GONE)??;
    let mut active = host
        .blob_uploads
        .0
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let stage = active
        .as_mut()
        .filter(|s| Arc::ptr_eq(&s.tag, &lease.tag))
        .ok_or(StatusCode::GONE)?;
    stage.offset = offset
        .checked_add(length)
        .ok_or(StatusCode::PAYLOAD_TOO_LARGE)?;
    stage.busy = false;
    lease.armed = false;
    Ok(())
}
pub(crate) async fn finish(
    State(host): State<Arc<Host>>,
    Path((handle, digest, token)): Path<(u64, String, String)>,
    headers: HeaderMap,
) -> Response {
    status(
        finish_inner(host, handle, digest, token, headers).await,
        StatusCode::CREATED,
    )
}
async fn finish_inner(
    host: Arc<Host>,
    handle: u64,
    digest: String,
    token: String,
    headers: HeaderMap,
) -> HttpResult<()> {
    let (_lease, send, _) = acquire(host, handle, &digest, &token, &headers)?;
    let (reply, result) = oneshot::channel();
    send.send(Command::Finish(reply))
        .await
        .map_err(|_| StatusCode::GONE)?;
    result.await.map_err(|_| StatusCode::GONE)?
}
pub(crate) async fn cancel(
    State(host): State<Arc<Host>>,
    Path((handle, digest, token)): Path<(u64, String, String)>,
    headers: HeaderMap,
) -> Response {
    // Withdrawal may interrupt an active append. Dropping its channel cannot authorize a finish.
    let result = (|| {
        let (session, _, _, _) = authorize(&host, &headers, handle, &digest, Capability::Write)?;
        let token = bulk::unhex(&token, 24).map_err(|_| StatusCode::BAD_REQUEST)?;
        let active = host
            .blob_uploads
            .0
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let stage = active
            .as_ref()
            .filter(|s| {
                s.session == session && s.handle == handle && s.digest == digest && s.token == token
            })
            .ok_or(StatusCode::NOT_FOUND)?;
        let tag = stage.tag.clone();
        drop(active);
        retire(&host, &tag);
        Ok(())
    })();
    status(result, StatusCode::NO_CONTENT)
}
