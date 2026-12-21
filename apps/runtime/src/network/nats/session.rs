use super::*;
use crate::network::protocol::{Envelope, Kind, op};
use async_nats::{HeaderMap, Message};
use tokio::{sync::mpsc, time::MissedTickBehavior};
async fn publish(
    service: &Service,
    subject: &str,
    sequence: &mut u64,
    control: Option<&str>,
    payload: bytes::Bytes,
) -> Result<(), ()> {
    *sequence = sequence.checked_add(1).ok_or(())?;
    let mut headers = HeaderMap::new();
    headers.insert(SEQUENCE, sequence.to_string().as_str());
    if let Some(control) = control {
        headers.insert(CONTROL, control);
    }
    timeout(
        service.host.config.io_timeout,
        service
            .client
            .publish_with_headers(subject.to_owned(), headers, payload),
    )
    .await
    .map_err(|_| ())?
    .map_err(|_| ())
}
fn receive(message: &Message, sequence: &mut u64) -> Result<Option<String>, ()> {
    let headers = message.headers.as_ref().ok_or(())?;
    let actual = headers
        .get(SEQUENCE)
        .ok_or(())?
        .as_str()
        .parse::<u64>()
        .map_err(|_| ())?;
    if Some(actual) != sequence.checked_add(1)
        || headers.get(SEQUENCE).ok_or(())?.as_str() != actual.to_string()
    {
        return Err(());
    }
    *sequence = actual;
    Ok(headers.get(CONTROL).map(|h| h.as_str().to_owned()))
}
#[allow(clippy::too_many_arguments)]
pub(super) async fn session(
    service: Arc<Service>,
    id: Vec<u8>,
    target: String,
    reply: Envelope,
    mut incoming: async_nats::Subscriber,
    output: mpsc::Sender<Envelope>,
    mut outgoing: mpsc::Receiver<Envelope>,
    mut killed: watch::Receiver<bool>,
) {
    let host = &service.host;
    let mut shutdown = host.shutdown.subscribe();
    let mut dead = service.dead.clone();
    let mut read_sequence = 0;
    let mut write_sequence = 0;
    let first = tokio::select! { first = timeout(host.config.handshake_timeout, incoming.next()) => first, _ = killed.changed() => return, _ = shutdown.changed() => return, _ = dead.changed() => return };
    let Ok(Some(first)) = first else {
        return;
    };
    if !first.payload.is_empty() || receive(&first, &mut read_sequence) != Ok(Some("ready".into()))
    {
        return;
    }
    let Ok(bytes) = host.protocol.encode(&reply) else {
        return;
    };
    if publish(&service, &target, &mut write_sequence, None, bytes.into())
        .await
        .is_err()
    {
        return;
    }
    let (controls, mut control_frames) = mpsc::channel::<(&'static str, bytes::Bytes)>(4);
    let (finished, mut writer_finished) = watch::channel(false);
    let writer_service = service.clone();
    let writer_id = id.clone();
    let writer_live = killed.clone();
    let writer = AbortOnDrop(tokio::spawn(async move {
        loop {
            let (control, payload) = tokio::select! {
                envelope = outgoing.recv() => {
                    let Some(mut envelope) = envelope else { break; };
                    let host = &writer_service.host;
                    if crate::network::bulk::external(&envelope, host.config.max_message_bytes / 2) {
                        let enabled = host.state.lock().ok().and_then(|s| s.sessions.get(&writer_id).map(|s| s.bulk)).unwrap_or(false);
                        if !enabled || host.transfers.outgoing(&writer_id, writer_live.clone(), &mut envelope).is_err() { break; }
                    }
                    let Ok(bytes) = host.protocol.encode(&envelope) else { break; };
                    (None, bytes.into())
                }
                control = control_frames.recv() => {
                    let Some((control, payload)) = control else { break; };
                    (Some(control),payload)
                }
            };
            if publish(
                &writer_service,
                &target,
                &mut write_sequence,
                control,
                payload,
            )
            .await
            .is_err()
            {
                break;
            }
            if control == Some("close") {
                let _ = writer_service.client.flush().await;
                break;
            }
        }
        finished.send_replace(true);
    }));
    let mut heartbeat = tokio::time::interval_at(
        tokio::time::Instant::now() + service.config.heartbeat_interval(),
        service.config.heartbeat_interval(),
    );
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut poll = tokio::time::interval(host.config.call_poll_interval);
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut awaiting_pong = None;
    let mut ping = 0u64;
    loop {
        if *dead.borrow() || *killed.borrow() || *shutdown.borrow() {
            break;
        }
        tokio::select! {
            _ = dead.changed() => break,
            _ = writer_finished.changed() => break,
            _ = killed.changed() => break,
            _ = shutdown.changed() => break,
            _ = poll.tick() => host.maintain(),
            _ = heartbeat.tick() => {
                if awaiting_pong.is_some() { break; }
                let Some(next) = ping.checked_add(1) else { break; };
                ping = next;
                let data = ping.to_be_bytes().to_vec();
                awaiting_pong = Some(data.clone());
                if controls.try_send(("ping", data.into())).is_err() { break; }
            }
            message = incoming.next() => {
                let Some(message) = message else { break; };
                match receive(&message, &mut read_sequence) {
                    Ok(Some(control)) if control == "pong" && awaiting_pong.as_deref() == Some(message.payload.as_ref()) => { awaiting_pong = None; continue; }
                    Ok(None) => {},
                    _ => break,
                }
                let Ok(mut request) = host.protocol.decode(&message.payload) else { break; };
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
    if let Ok(mut state) = host.state.lock() {
        state.disconnect(&id);
    }
    if !*writer_finished.borrow() && controls.try_send(("close", bytes::Bytes::new())).is_ok() {
        let _ = timeout(host.config.io_timeout, writer_finished.changed()).await;
    }
    drop(writer);
}
