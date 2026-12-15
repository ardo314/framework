//! Finite immutable binary content. Session credentials scope every HTTP operation.
use crate::network::{Capability, bulk, state::Host};
use crate::{BlobError, BlobRef, WorldId};
use axum::{
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use std::sync::Arc;
use tokio::sync::mpsc;

type HttpResult<T> = Result<T, StatusCode>;
#[path = "blobs/staged.rs"]
mod staged;
pub(crate) use staged::{Uploads, append, begin, cancel, finish};

const CHUNK: usize = 64 * 1024;

fn error(error: BlobError) -> StatusCode {
    match error {
        BlobError::Unavailable => StatusCode::NOT_FOUND,
        BlobError::Range => StatusCode::RANGE_NOT_SATISFIABLE,
        BlobError::Limit => StatusCode::PAYLOAD_TOO_LARGE,
        BlobError::Integrity => StatusCode::UNPROCESSABLE_ENTITY,
        BlobError::Busy => StatusCode::TOO_MANY_REQUESTS,
        BlobError::Io(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}
fn authorize(
    host: &Host,
    headers: &HeaderMap,
    handle: u64,
    digest: &str,
    capability: Capability,
) -> HttpResult<(
    Vec<u8>,
    WorldId,
    BlobRef,
    tokio::sync::watch::Receiver<bool>,
)> {
    let (session, live) = bulk::authenticate(host, headers)?;
    let key = bulk::unhex(digest, 32).map_err(|_| StatusCode::BAD_REQUEST)?;
    let state = host
        .state
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let participant = state
        .sessions
        .get(&session)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if !participant.worlds.contains(&handle) || !participant.capabilities.contains(&capability) {
        return Err(StatusCode::FORBIDDEN);
    }
    let id = *state.worlds.get(&handle).ok_or(StatusCode::NOT_FOUND)?;
    let reference = state
        .store
        .world(id)
        .map_err(|_| StatusCode::NOT_FOUND)?
        .blob_reference(key);
    Ok((session, id, reference, live))
}

enum UploadMessage {
    Chunk(Vec<u8>),
    Finish,
}

pub(crate) async fn upload(
    State(host): State<Arc<Host>>,
    Path((handle, digest)): Path<(u64, String)>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    match upload_inner(host, handle, digest, headers, body).await {
        Ok(()) => StatusCode::CREATED.into_response(),
        Err(status) => status.into_response(),
    }
}
async fn upload_inner(
    host: Arc<Host>,
    handle: u64,
    digest: String,
    headers: HeaderMap,
    body: Body,
) -> HttpResult<()> {
    let (_, world, reference, mut live) =
        authorize(&host, &headers, handle, &digest, Capability::Write)?;
    let length: u64 = headers
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or(StatusCode::LENGTH_REQUIRED)?;
    let key = reference
        .key()
        .try_into()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let store = host.blobs.clone().ok_or(StatusCode::NOT_IMPLEMENTED)?;
    let (send, mut receive) = mpsc::channel(2);
    let mut worker = tokio::task::spawn_blocking(move || {
        // Admission never queues a blocking worker behind a slow uploader.
        let mut store = store
            .try_lock()
            .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
        let mut upload = store.begin_upload(world, length, key).map_err(error)?;
        while let Some(message) = receive.blocking_recv() {
            match message {
                UploadMessage::Chunk(bytes) => upload.write_chunk(&bytes).map_err(error)?,
                UploadMessage::Finish => return upload.finish().map(|_| ()).map_err(error),
            }
        }
        Err(StatusCode::REQUEST_TIMEOUT)
    });
    let transfer = async {
        let mut stream = body.into_data_stream();
        let mut count = 0u64;
        while let Some(frame) = stream.next().await {
            let frame = frame.map_err(|_| StatusCode::BAD_REQUEST)?;
            count = count
                .checked_add(frame.len() as u64)
                .ok_or(StatusCode::PAYLOAD_TOO_LARGE)?;
            if count > length {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            for chunk in frame.chunks(CHUNK) {
                send.send(UploadMessage::Chunk(chunk.to_vec()))
                    .await
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            }
        }
        if count != length {
            return Err(StatusCode::BAD_REQUEST);
        }
        authorize(&host, &headers, handle, &digest, Capability::Write)?;
        send.send(UploadMessage::Finish)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        Ok(())
    };
    let outcome = tokio::select! {
        result = tokio::time::timeout(host.config.transfer_ttl, transfer) => result.unwrap_or(Err(StatusCode::REQUEST_TIMEOUT)),
        _ = live.changed() => Err(StatusCode::UNAUTHORIZED),
        result = &mut worker => return result.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
    };
    drop(send); // closes the worker's channel on abort, causing staging cleanup
    let completed = worker.await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if outcome == Err(StatusCode::SERVICE_UNAVAILABLE) && completed.is_err() {
        return completed;
    }
    outcome?;
    completed
}

/// One bounded range per GET; clients iterate ranges for large assets.
pub(crate) async fn read(
    State(host): State<Arc<Host>>,
    Path((handle, digest)): Path<(u64, String)>,
    headers: HeaderMap,
) -> Response {
    match read_inner(host, handle, digest, headers).await {
        Ok(response) => response,
        Err(status) => status.into_response(),
    }
}
async fn read_inner(
    host: Arc<Host>,
    handle: u64,
    digest: String,
    headers: HeaderMap,
) -> HttpResult<Response> {
    let (_, world, reference, _) = authorize(&host, &headers, handle, &digest, Capability::Read)?;
    let range = headers
        .get("range")
        .map(|v| v.to_str().map_err(|_| StatusCode::BAD_REQUEST))
        .transpose()?;
    let (offset, end) = match range {
        None => (0, None),
        Some(value) => {
            let (start, end) = value
                .strip_prefix("bytes=")
                .and_then(|v| v.split_once('-'))
                .ok_or(StatusCode::RANGE_NOT_SATISFIABLE)?;
            (
                start
                    .parse::<u64>()
                    .map_err(|_| StatusCode::RANGE_NOT_SATISFIABLE)?,
                if end.is_empty() {
                    None
                } else {
                    Some(
                        end.parse::<u64>()
                            .map_err(|_| StatusCode::RANGE_NOT_SATISFIABLE)?,
                    )
                },
            )
        }
    };
    let store = host.blobs.clone().ok_or(StatusCode::NOT_IMPLEMENTED)?;
    let (bytes, total) = tokio::task::spawn_blocking(move || {
        let store = store
            .try_lock()
            .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
        let total = store.length(world, &reference).map_err(error)?;
        let requested = match end {
            Some(end) => end
                .checked_sub(offset)
                .and_then(|v| v.checked_add(1))
                .ok_or(StatusCode::RANGE_NOT_SATISFIABLE)?,
            None => total
                .checked_sub(offset)
                .ok_or(StatusCode::RANGE_NOT_SATISFIABLE)?,
        };
        if requested > CHUNK as u64 {
            return Err(StatusCode::RANGE_NOT_SATISFIABLE);
        }
        let mut bytes = vec![0; requested as usize];
        let count = store
            .read_range(world, &reference, offset, &mut bytes)
            .map_err(error)?;
        bytes.truncate(count);
        Ok((bytes, total))
    })
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)??;
    let status = if range.is_some() {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    if range.is_some() && bytes.is_empty() {
        return Err(StatusCode::RANGE_NOT_SATISFIABLE);
    }
    let content_range = if range.is_some() {
        Some(format!(
            "bytes {}-{}/{total}",
            offset,
            offset + bytes.len() as u64 - 1
        ))
    } else {
        None
    };
    let mut response = (status, bytes).into_response();
    response.headers_mut().insert(
        "accept-ranges",
        "bytes"
            .parse()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
    );
    response.headers_mut().insert(
        "x-framework-sha256",
        digest.parse().map_err(|_| StatusCode::BAD_REQUEST)?,
    );
    if let Some(value) = content_range {
        response.headers_mut().insert(
            "content-range",
            value.parse().map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
        );
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{
        CredentialGrant, ParticipantKind, ServerConfig,
        protocol::{self, list, op, primitive, text, tuple, types},
    };
    use crate::{BlobLimits, BlobStore, Value, WorldStore};
    use http_body_util::BodyExt;
    use sha2::{Digest, Sha256};
    use std::{fs, path::PathBuf, sync::Mutex, time::Duration};
    use tokio::sync::watch;

    struct Directory(PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn fixture() -> (Directory, Arc<Host>, Vec<u8>) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "framework-http-blobs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let mut worlds = WorldStore::new().unwrap();
        let world = worlds.create_world().unwrap();
        worlds.create_world().unwrap();
        let credential = "durable-blob-test-credential-00000000001";
        let mut host = Host::new(
            worlds,
            vec![
                CredentialGrant::new(
                    credential,
                    ParticipantKind::Native,
                    [world],
                    [Capability::Read, Capability::Write],
                )
                .unwrap(),
            ],
            ServerConfig {
                transfer_ttl: Duration::from_secs(5),
                ..Default::default()
            },
        )
        .unwrap();
        host.blobs = Some(Arc::new(Mutex::new(
            BlobStore::open(&path, BlobLimits::default()).unwrap(),
        )));
        let host = Arc::new(host);
        let hello = host
            .protocol
            .request(
                1,
                None,
                op::HELLO,
                &types(vec![
                    text(),
                    list(primitive("u16")),
                    list(text()),
                    list(primitive("u8")),
                ]),
                &tuple(vec![
                    Value::String(credential.into()),
                    Value::List(vec![Value::U16(protocol::VERSION)]),
                    Value::List(vec![
                        Value::String(protocol::VALUE_PROFILE.into()),
                        Value::String(protocol::BULK_PROFILE.into()),
                    ]),
                    Value::List(vec![Value::U8(0), Value::U8(1)]),
                ]),
            )
            .unwrap();
        let (output, _) = mpsc::channel(8);
        let (kill, _) = watch::channel(false);
        let (session, _) = host.authenticate(&hello, false, output, kill).unwrap();
        (Directory(path), host, session)
    }
    fn headers(session: &[u8], length: usize) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-framework-session", bulk::hex(session).parse().unwrap());
        headers.insert("content-length", length.to_string().parse().unwrap());
        headers
    }
    async fn get(host: Arc<Host>, digest: &str, headers: HeaderMap) -> Response {
        read(State(host), Path((1, digest.into())), headers).await
    }

    #[tokio::test]
    async fn authenticated_upload_read_range_integrity_world_and_origin_fencing() {
        let (_directory, host, session) = fixture();
        let data = vec![0x71; 200_000];
        let digest = bulk::hex(&Sha256::digest(&data));
        let response = upload(
            State(host.clone()),
            Path((1, digest.clone())),
            headers(&session, data.len()),
            Body::from(data),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let mut h = headers(&session, 0);
        h.insert("range", "bytes=65000-65999".parse().unwrap());
        let response = get(host.clone(), &digest, h.clone()).await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response.headers()["content-range"],
            "bytes 65000-65999/200000"
        );
        assert_eq!(
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .as_ref(),
            &[0x71; 1000]
        );
        assert_eq!(
            get(host.clone(), &digest, headers(&session, 0))
                .await
                .status(),
            StatusCode::RANGE_NOT_SATISFIABLE
        );
        assert_eq!(
            read(State(host.clone()), Path((2, digest.clone())), h.clone())
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        h.insert("origin", "https://untrusted.invalid".parse().unwrap());
        assert_eq!(
            get(host.clone(), &digest, h).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get(host.clone(), &digest, HeaderMap::new()).await.status(),
            StatusCode::BAD_REQUEST
        );
        let wrong = bulk::hex(&Sha256::digest(b"expected"));
        assert_eq!(
            upload(
                State(host.clone()),
                Path((1, wrong.clone())),
                headers(&session, 4),
                Body::from("fail")
            )
            .await
            .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            get(host.clone(), &wrong, headers(&session, 0))
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        host.state.lock().unwrap().disconnect(&session);
        assert_eq!(
            get(host.clone(), &digest, headers(&session, 0))
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn stalled_upload_keeps_world_controls_available_and_disconnect_aborts_staging() {
        let (directory, host, session) = fixture();
        let digest = bulk::hex(&Sha256::digest(b"test"));
        let (send, receive) = mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(1);
        let stream = futures_util::stream::unfold(receive, |mut receive| async {
            receive.recv().await.map(|item| (item, receive))
        });
        let pending = tokio::spawn(upload(
            State(host.clone()),
            Path((1, digest.clone())),
            headers(&session, 4),
            Body::from_stream(stream),
        ));
        send.send(Ok(bytes::Bytes::from_static(b"te")))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                // Upload admission intentionally uses try_lock. Polling that same
                // mutex can reject the upload being observed. Its staging file
                // proves the worker was admitted without introducing contention.
                if fs::read_dir(&directory.0).unwrap().count() > 1 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let request = host
            .protocol
            .request(2, None, op::WORLDS, &types(vec![]), &tuple(vec![]))
            .unwrap();
        assert_eq!(
            host.dispatch(&session, &request).unwrap().kind,
            protocol::Kind::Reply
        );
        host.state.lock().unwrap().disconnect(&session);
        assert_eq!(pending.await.unwrap().status(), StatusCode::UNAUTHORIZED);
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1); // only lock remains
        drop(send);
    }
    fn stage_headers(session: &[u8], length: usize) -> HeaderMap {
        let mut h = headers(session, 0);
        h.insert(
            "x-framework-blob-length",
            length.to_string().parse().unwrap(),
        );
        h
    }
    async fn staged_begin(
        host: Arc<Host>,
        session: &[u8],
        digest: &str,
        token: &str,
        length: usize,
    ) -> Response {
        begin(
            State(host),
            Path((1, digest.into(), token.into())),
            stage_headers(session, length),
        )
        .await
    }
    async fn staged_chunk(
        host: Arc<Host>,
        session: &[u8],
        digest: &str,
        token: &str,
        offset: usize,
        data: &[u8],
    ) -> Response {
        let mut h = headers(session, data.len());
        h.insert("x-framework-offset", offset.to_string().parse().unwrap());
        append(
            State(host),
            Path((1, digest.into(), token.into())),
            h,
            Body::from(data.to_vec()),
        )
        .await
    }
    async fn idle(host: &Host) {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if host.blobs.as_ref().unwrap().try_lock().is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn checkpoint_lock_contention_rejects_admission_without_retaining_the_upload() {
        let (_directory, host, session) = fixture();
        let digest = bulk::hex(&Sha256::digest(b"test"));
        let token = "44".repeat(24);
        let store = host.blobs.as_ref().unwrap().clone();
        let (locked, acquired) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        // Checkpoint publication holds this same mutex across disk I/O. Synchronize
        // directly rather than hoping an upload collides with the periodic timer.
        let checkpoint = tokio::task::spawn_blocking(move || {
            let _guard = store.lock().unwrap();
            locked.send(()).unwrap();
            released.recv().unwrap();
        });
        acquired.await.unwrap();
        let rejected = staged_begin(host.clone(), &session, &digest, &token, 4).await;
        release.send(()).unwrap();
        checkpoint.await.unwrap();
        assert_eq!(rejected.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, &token, 4)
                .await
                .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            staged_chunk(host.clone(), &session, &digest, &token, 0, b"test")
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            finish(
                State(host.clone()),
                Path((1, digest, token)),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::CREATED
        );
        idle(&host).await;
    }
    #[tokio::test]
    async fn staged_chunks_commit_atomically_and_verify_integrity_and_exact_offsets() {
        let (_directory, host, session) = fixture();
        let data = vec![0x51; 100_000];
        let digest = bulk::hex(&Sha256::digest(&data));
        let token = "11".repeat(24);
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, &token, data.len())
                .await
                .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, &token, data.len())
                .await
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            staged_begin(
                host.clone(),
                &session,
                &digest,
                &"22".repeat(24),
                data.len()
            )
            .await
            .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            get(host.clone(), &digest, headers(&session, 0))
                .await
                .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            staged_chunk(host.clone(), &session, &digest, &token, 0, &data[..CHUNK])
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            staged_chunk(
                host.clone(),
                &session,
                &digest,
                &token,
                CHUNK,
                &data[CHUNK..]
            )
            .await
            .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            finish(
                State(host.clone()),
                Path((1, digest.clone(), token.clone())),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::CREATED
        );
        idle(&host).await;
        let mut h = headers(&session, 0);
        h.insert("range", "bytes=65530-65540".parse().unwrap());
        let response = get(host.clone(), &digest, h).await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .as_ref(),
            &data[65530..65541]
        );
        assert_eq!(
            finish(
                State(host.clone()),
                Path((1, digest.clone(), token.clone())),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        let bad = "00".repeat(32);
        assert_eq!(
            staged_begin(host.clone(), &session, &bad, &token, 1)
                .await
                .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            staged_chunk(host.clone(), &session, &bad, &token, 0, b"x")
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            finish(
                State(host.clone()),
                Path((1, bad.clone(), token.clone())),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        idle(&host).await;
        assert_eq!(
            get(host.clone(), &bad, headers(&session, 0)).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            staged_begin(host.clone(), &session, &bad, &token, 2)
                .await
                .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            staged_chunk(host.clone(), &session, &bad, &token, 1, b"x")
                .await
                .status(),
            StatusCode::CONFLICT
        );
        idle(&host).await;
        assert_eq!(
            staged_chunk(host.clone(), &session, &bad, &token, 0, b"x")
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    #[tokio::test(start_paused = true)]
    async fn staged_expiry_disconnect_cancel_and_invalid_inputs_release_storage() {
        let (_directory, mut host, session) = fixture();
        Arc::get_mut(&mut host).unwrap().config.transfer_ttl = Duration::from_millis(40);
        let token = "33".repeat(24);
        let digest = bulk::hex(&Sha256::digest([]));
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, "invalid", 0)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, &token, 0)
                .await
                .status(),
            StatusCode::CREATED
        );
        // Expire only when the test advances time, never during slow CI disk I/O.
        tokio::time::advance(Duration::from_millis(70)).await;
        idle(&host).await;
        assert_eq!(
            finish(
                State(host.clone()),
                Path((1, digest.clone(), token.clone())),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, &token, 0)
                .await
                .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            cancel(
                State(host.clone()),
                Path((1, digest.clone(), token.clone())),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::NO_CONTENT
        );
        idle(&host).await;
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, &token, 0)
                .await
                .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            finish(
                State(host.clone()),
                Path((1, digest.clone(), token.clone())),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::CREATED
        );
        idle(&host).await;
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, &token, 0)
                .await
                .status(),
            StatusCode::CREATED
        );
        let mut oversized = stage_headers(&session, 0);
        oversized.insert("content-length", "65537".parse().unwrap());
        oversized.insert("x-framework-offset", "0".parse().unwrap());
        assert_eq!(
            append(
                State(host.clone()),
                Path((1, digest.clone(), token.clone())),
                oversized,
                Body::empty()
            )
            .await
            .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        idle(&host).await;
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, &token, 0)
                .await
                .status(),
            StatusCode::CREATED
        );
        host.state.lock().unwrap().disconnect(&session);
        tokio::time::advance(Duration::from_millis(10)).await;
        idle(&host).await;
        assert_eq!(
            finish(
                State(host.clone()),
                Path((1, digest, token)),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    #[tokio::test]
    async fn staged_cancellation_interrupts_a_stalled_chunk_body_without_resuming() {
        let (_directory, host, session) = fixture();
        let token = "44".repeat(24);
        let digest = bulk::hex(&Sha256::digest(b"x"));
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, &token, 1)
                .await
                .status(),
            StatusCode::CREATED
        );
        let mut h = headers(&session, 1);
        h.insert("x-framework-offset", "0".parse().unwrap());
        let stream = futures_util::stream::pending::<Result<bytes::Bytes, std::io::Error>>();
        let task = tokio::spawn(append(
            State(host.clone()),
            Path((1, digest.clone(), token.clone())),
            h,
            Body::from_stream(stream),
        ));
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(
            cancel(
                State(host.clone()),
                Path((2, digest.clone(), token.clone())),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            cancel(
                State(host.clone()),
                Path((1, digest.clone(), "55".repeat(24))),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            cancel(
                State(host.clone()),
                Path((1, digest.clone(), token.clone())),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap()
                .status(),
            StatusCode::GONE
        );
        idle(&host).await;
        assert_eq!(
            staged_chunk(host.clone(), &session, &digest, &token, 0, b"x")
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(host.clone(), &digest, headers(&session, 0))
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, &token, 1)
                .await
                .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            finish(
                State(host.clone()),
                Path((1, digest.clone(), token)),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        idle(&host).await;
    }
    #[tokio::test]
    async fn staged_tokens_are_session_bound_and_declared_lengths_are_bounded() {
        let (_directory, host, session) = fixture();
        let hello = host
            .protocol
            .request(
                1,
                None,
                op::HELLO,
                &types(vec![
                    text(),
                    list(primitive("u16")),
                    list(text()),
                    list(primitive("u8")),
                ]),
                &tuple(vec![
                    Value::String("durable-blob-test-credential-00000000001".into()),
                    Value::List(vec![Value::U16(protocol::VERSION)]),
                    Value::List(vec![
                        Value::String(protocol::VALUE_PROFILE.into()),
                        Value::String(protocol::BULK_PROFILE.into()),
                    ]),
                    Value::List(vec![Value::U8(0), Value::U8(1)]),
                ]),
            )
            .unwrap();
        let (output, _) = mpsc::channel(8);
        let (kill, _) = watch::channel(false);
        let (foreign, _) = host.authenticate(&hello, false, output, kill).unwrap();
        let token = "66".repeat(24);
        let digest = bulk::hex(&Sha256::digest(b"x"));
        assert_eq!(
            staged_begin(
                host.clone(),
                &session,
                &digest,
                &token,
                17 * 1024 * 1024 * 1024
            )
            .await
            .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        idle(&host).await;
        assert_eq!(
            staged_begin(host.clone(), &session, &digest, &token, 1)
                .await
                .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            staged_chunk(host.clone(), &foreign, &digest, &token, 0, b"x")
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            cancel(
                State(host.clone()),
                Path((1, digest.clone(), token.clone())),
                headers(&foreign, 0)
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            staged_chunk(host.clone(), &session, &digest, &token, 0, b"x")
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            finish(
                State(host.clone()),
                Path((1, digest, token)),
                headers(&session, 0)
            )
            .await
            .status(),
            StatusCode::CREATED
        );
        idle(&host).await;
    }
}
