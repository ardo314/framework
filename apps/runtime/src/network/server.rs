use crate::WorldStore;
use crate::network::{ConfigError, CredentialGrant, ServerConfig, state::Host};
#[cfg(test)]
use crate::network::{
    protocol::{Envelope, Kind, ProtocolError, op},
    task::AbortOnDrop,
};
use axum::{Router, http::StatusCode, routing::get};
#[cfg(test)]
use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::HeaderMap,
    response::{IntoResponse, Response},
};
#[cfg(test)]
use futures_util::{SinkExt, StreamExt};
use std::sync::{Arc, atomic::Ordering};
#[cfg(test)]
use tokio::{
    sync::{OwnedSemaphorePermit, mpsc, watch},
    time::{Instant, MissedTickBehavior, interval_at, timeout},
};

/// HTTP host for temporary operation bodies and durable content.
#[derive(Clone)]
pub struct Server {
    pub(super) host: Arc<Host>,
}
impl Server {
    /// Explicitly retires an inactive source world. Sessions granted that world
    /// are disconnected so their transient work/registrations cannot survive it.
    /// Sessions spanning other worlds also lose their transient connections; other
    /// worlds' persistent state is retained. Physical quiescence remains cooperative.
    #[cfg(test)]
    pub async fn retire_world(
        &self,
        world: crate::WorldId,
    ) -> Result<(), crate::WorldPackageError> {
        use crate::{Error, WorldPackageError, WorldState};
        let host = self.host.clone();
        tokio::task::spawn_blocking(move || {
            let mut blobs = host
                .blobs
                .as_ref()
                .map(|blobs| blobs.try_lock().map_err(|_| WorldPackageError::Busy))
                .transpose()?;
            let mut state = host.state.lock().map_err(|_| WorldPackageError::Busy)?;
            if state.store.world(world)?.state() != WorldState::Inactive {
                return Err(Error::WorldInUse(world).into());
            }
            let handles: std::collections::BTreeSet<_> = state
                .worlds
                .iter()
                .filter(|(_, id)| **id == world)
                .map(|(handle, _)| *handle)
                .collect();
            let sessions: Vec<_> = state
                .sessions
                .iter()
                .filter(|(_, session)| !session.worlds.is_disjoint(&handles))
                .map(|(id, _)| id.clone())
                .collect();
            for session in sessions {
                state.disconnect(&session);
            }
            state.store.retire_world(world, blobs.as_deref_mut())?;
            state.worlds.retain(|_, id| *id != world);
            Ok(())
        })
        .await
        .map_err(|_| WorldPackageError::Busy)?
    }
    /// Captures a host-requested world package plan on a blocking worker. Write
    /// the returned owned plan outside world access; content leases survive edits.
    /// This grants no new client operation or cross-world session capability.
    #[cfg(test)]
    pub async fn prepare_world_export(
        &self,
        world: crate::WorldId,
        limits: crate::WorldPackageLimits,
    ) -> Result<crate::WorldExport, crate::WorldPackageError> {
        use crate::WorldPackageError;
        let host = self.host.clone();
        tokio::task::spawn_blocking(move || {
            let blobs = host
                .blobs
                .as_ref()
                .map(|blobs| blobs.try_lock().map_err(|_| WorldPackageError::Busy))
                .transpose()?;
            let state = host.state.lock().map_err(|_| WorldPackageError::Busy)?;
            state
                .store
                .prepare_world_export(world, blobs.as_deref(), limits)
        })
        .await
        .map_err(|_| WorldPackageError::Busy)?
    }
    /// Starts opt-in periodic checkpoints. Replies still acknowledge in-memory
    /// mutations; crashes can lose changes since the last completed checkpoint.
    /// Retain the returned task and monitor its status for failed checkpoints.
    pub fn start_persistence(
        &self,
        checkpoints: crate::CheckpointStore,
        interval: std::time::Duration,
    ) -> Result<crate::network::PersistenceTask, crate::PersistenceError> {
        crate::network::persistence::start(self.host.clone(), checkpoints, interval)
    }
    /// Runs explicit content collection against all hosted world roots. Uploads
    /// cause a busy error instead of queuing collection behind network I/O.
    #[cfg(test)]
    pub async fn collect_blobs(&self) -> Result<usize, crate::BlobError> {
        use crate::BlobError;
        let host = self.host.clone();
        tokio::task::spawn_blocking(move || {
            let blobs = host.blobs.as_ref().ok_or(BlobError::Unavailable)?;
            let mut blobs = blobs.try_lock().map_err(|_| BlobError::Busy)?;
            let state = host.state.lock().map_err(|_| BlobError::Unavailable)?;
            blobs.collect(&state.store)
        })
        .await
        .map_err(|_| BlobError::Unavailable)?
    }
    /// Takes ownership of a durable content store. Content I/O runs on blocking
    /// workers independently of world access. Existing worlds must have their
    /// trusted content grants restored before handing the stores to this server.
    pub fn with_blobs(
        store: WorldStore,
        blobs: crate::BlobStore,
        grants: Vec<CredentialGrant>,
        config: ServerConfig,
    ) -> Result<Self, ConfigError> {
        let mut host = Host::new(store, grants, config)?;
        host.blobs = Some(Arc::new(std::sync::Mutex::new(blobs)));
        Ok(Self {
            host: Arc::new(host),
        })
    }
    /// Takes ownership of loaded worlds and explicit credential grants.
    /// No world is started by constructing the server.
    #[cfg(test)]
    pub fn new(
        store: WorldStore,
        grants: Vec<CredentialGrant>,
        config: ServerConfig,
    ) -> Result<Self, ConfigError> {
        Ok(Self {
            host: Arc::new(Host::new(store, grants, config)?),
        })
    }
    /// Creates a router for an embedding host's HTTP listener/TLS boundary.
    #[cfg(test)]
    pub fn router(&self) -> Router {
        self.http_router()
            .route("/v1/ws", get(upgrade).with_state(self.host.clone()))
    }
    /// HTTP bulk/blob access, without the legacy WebSocket session endpoint.
    pub fn http_router(&self) -> Router {
        Router::new()
            .route(
                "/v1/blobs/{world}/{digest}",
                get(crate::network::blobs::read)
                    .put(crate::network::blobs::upload)
                    .options(|| async { StatusCode::NO_CONTENT }),
            )
            .route(
                "/v1/blobs/{world}/{digest}/uploads/{token}",
                axum::routing::post(crate::network::blobs::begin)
                    .put(crate::network::blobs::append)
                    .delete(crate::network::blobs::cancel)
                    .options(|| async { StatusCode::NO_CONTENT }),
            )
            .route(
                "/v1/blobs/{world}/{digest}/uploads/{token}/finish",
                axum::routing::post(crate::network::blobs::finish)
                    .options(|| async { StatusCode::NO_CONTENT }),
            )
            .route(
                "/v1/transfers/{token}",
                get(crate::network::bulk::download)
                    .put(crate::network::bulk::upload)
                    .delete(crate::network::bulk::withdraw)
                    .options(|| async { StatusCode::NO_CONTENT }),
            )
            .layer(axum::extract::DefaultBodyLimit::disable())
            .layer(axum::middleware::from_fn_with_state(
                self.host.clone(),
                crate::network::bulk::cors,
            ))
            .with_state(self.host.clone())
    }
    /// Rejects new sessions, disconnects existing sessions and releases their registrations.
    pub fn shutdown(&self) {
        self.host.closing.store(true, Ordering::Release);
        let _ = self.host.shutdown.send(true);
        if let Ok(mut state) = self.host.state.lock() {
            let ids: Vec<_> = state.sessions.keys().cloned().collect();
            for id in ids {
                state.disconnect(&id);
            }
        }
    }
}

#[cfg(test)]
async fn upgrade(
    State(host): State<Arc<Host>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if host.closing.load(Ordering::Acquire) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let browser = match headers.get("origin") {
        None => false,
        Some(origin) => match origin.to_str() {
            Ok(origin)
                if host
                    .config
                    .allowed_origins
                    .iter()
                    .any(|allowed| allowed == origin) =>
            {
                true
            }
            _ => return StatusCode::FORBIDDEN.into_response(),
        },
    };
    let Ok(slot) = host.slots.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let max = host.config.max_message_bytes;
    ws.max_message_size(max)
        .max_frame_size(max)
        .write_buffer_size(0)
        .max_write_buffer_size(max * 2)
        .on_upgrade(move |socket| session(host, socket, browser, slot))
}

pub(super) struct SessionLease {
    pub(super) host: Arc<Host>,
    pub(super) id: Option<Vec<u8>>,
}
impl Drop for SessionLease {
    fn drop(&mut self) {
        if let (Some(id), Ok(mut state)) = (&self.id, self.host.state.lock()) {
            state.disconnect(id);
        }
    }
}

#[cfg(test)]
async fn send(
    host: &Host,
    socket: &mut WebSocket,
    envelope: &Envelope,
) -> Result<(), ProtocolError> {
    let bytes = host.protocol.encode(envelope)?;
    send_message(host, socket, Message::Binary(bytes.into())).await
}

#[cfg(test)]
async fn send_message(
    host: &Host,
    socket: &mut WebSocket,
    message: Message,
) -> Result<(), ProtocolError> {
    timeout(host.config.io_timeout, socket.send(message))
        .await
        .map_err(|_| ProtocolError::new("timeout", "socket write timed out"))?
        .map_err(|_| ProtocolError::new("disconnected", "socket write failed"))
}

#[cfg(test)]
async fn session(
    host: Arc<Host>,
    mut socket: WebSocket,
    browser: bool,
    _slot: OwnedSemaphorePermit,
) {
    let mut lease = SessionLease {
        host: host.clone(),
        id: None,
    };
    let mut shutdown = host.shutdown.subscribe();
    let (output, mut outgoing) = mpsc::channel(host.config.output_queue);
    let (kill, mut killed) = watch::channel(false);
    let first = tokio::select! {
        _ = shutdown.changed() => return,
        first = timeout(host.config.handshake_timeout, socket.recv()) => first,
    };
    let Ok(Some(Ok(Message::Binary(bytes)))) = first else {
        return;
    };
    let Ok(request) = host.protocol.decode(&bytes) else {
        return;
    };
    let (id, reply) = match host.authenticate(&request, browser, output.clone(), kill) {
        Ok(authenticated) => authenticated,
        Err(error) => {
            if let Ok(reply) = host.protocol.error(&request, error) {
                let _ = send(&host, &mut socket, &reply).await;
            }
            return;
        }
    };
    lease.id = Some(id.clone());
    drop(request);
    drop(bytes);
    if send(&host, &mut socket, &reply).await.is_err() {
        return;
    }
    let (mut sink, mut incoming) = socket.split();
    let (controls, mut control_frames) = mpsc::channel::<Message>(4);
    let (finished, mut writer_finished) = watch::channel(false);
    let writer_host = host.clone();
    let writer_id = id.clone();
    let writer_live = killed.clone();
    let _writer = AbortOnDrop(tokio::spawn(async move {
        loop {
            let message = tokio::select! {
                envelope = outgoing.recv() => match envelope {
                    Some(mut envelope) => {
                        if crate::network::bulk::external(&envelope, writer_host.config.max_message_bytes / 2) {
                            let enabled = writer_host.state.lock().ok().and_then(|s| s.sessions.get(&writer_id).map(|s| s.bulk)).unwrap_or(false);
                            if !enabled || writer_host.transfers.outgoing(&writer_id, writer_live.clone(), &mut envelope).is_err() { break; }
                        }
                        match writer_host.protocol.encode(&envelope) { Ok(bytes) => Message::Binary(bytes.into()), Err(_) => break }
                    },
                    None => break,
                },
                message = control_frames.recv() => match message { Some(message) => message, None => break },
            };
            if !matches!(
                timeout(writer_host.config.io_timeout, sink.send(message)).await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
        let _ = finished.send(true);
    }));
    let mut call_poll = tokio::time::interval(host.config.call_poll_interval);
    call_poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut heartbeat = interval_at(
        Instant::now() + host.config.heartbeat_interval,
        host.config.heartbeat_interval,
    );
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut ping_sequence = 0u64;
    let mut awaiting_pong = None;
    loop {
        if *killed.borrow() || *shutdown.borrow() {
            break;
        }
        tokio::select! {
            _ = heartbeat.tick() => {
                if awaiting_pong.is_some() { break; }
                let Some(next) = ping_sequence.checked_add(1) else { break; };
                ping_sequence = next;
                let payload = next.to_be_bytes().to_vec();
                awaiting_pong = Some(payload.clone());
                if controls.try_send(Message::Ping(payload.into())).is_err() { break; }
            }
            _ = call_poll.tick() => host.maintain(),
            _ = writer_finished.changed() => break,
            _ = shutdown.changed() => break,
            _ = killed.changed() => break,
            frame = incoming.next() => {
                let mut request = match frame {
                    Some(Ok(Message::Binary(bytes))) => match host.protocol.decode(&bytes) { Ok(request) => request, Err(_) => break },
                    Some(Ok(Message::Ping(payload))) => { if controls.try_send(Message::Pong(payload)).is_err() { break; } continue; },
                    Some(Ok(Message::Pong(payload))) => { if awaiting_pong.as_deref() == Some(payload.as_ref()) { awaiting_pong = None; } continue; }
                    _ => break,
                };
                let _bulk_lease = if request.operation & crate::network::protocol::BULK_BIT != 0 {
                    let enabled = host.state.lock().ok().and_then(|s| s.sessions.get(&id).map(|s| s.bulk)).unwrap_or(false);
                    if !enabled { break; }
                    match host.transfers.incoming(&id, &mut request) { Ok(lease) => Some(lease), Err(_) => break }
                } else { None };
                if request.kind != Kind::Request {
                    if host.complete(&id, &request).is_err() { break; }
                    continue;
                }
                let result = match request.operation {
                    op::SUBSCRIBE_QUERY | op::SUBSCRIBE_INSTANCES | op::SUBSCRIBE_BROWSE | op::SUBSCRIBE_EVENT | op::UNSUBSCRIBE => host.subscription(&id, &request).map(|_| None),
                    op::STREAM_CREDIT | op::STREAM_ITEM | op::STREAM_END | op::STREAM_FINISH | op::STREAM_CANCEL => host.stream_operation(&id, &request).map(Some),
                    op::PUBLISH_EVENT => host.publish_event(&id, &request).map(Some),
                    op::INVOKE => host.invoke(&id, &request).map(|_| None),
                    op::CANCEL_CALL => host.cancel_call(&id, &request).map(Some),
                    _ => host.dispatch(&id, &request).map(Some),
                };
                let reply = match result { Ok(reply) => reply, Err(error) => match host.protocol.error(&request, error) { Ok(reply) => Some(reply), Err(_) => break } };
                if let Some(reply) = reply { if output.try_send(reply).is_err() { break; } }
            }
        }
    }
}
