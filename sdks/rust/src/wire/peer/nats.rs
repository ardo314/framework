//! The NATS library owns its wire protocol. This adapter supplies a bounded,
//! terminal duplex stream to the existing correlation/execution driver.
use super::*;
use async_nats::HeaderMap;
use http_body_util::{BodyExt, Full};
use hyper::{Request, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use tokio::net::TcpStream;

#[derive(Deserialize)]
struct Descriptor {
    url: String,
    token: String,
    input: String,
    output: String,
    idle_timeout_ms: u64,
}

async fn bootstrap(
    url: &str,
    hello: Vec<u8>,
    config: &PeerConfig,
) -> Result<Descriptor, PeerError> {
    let uri: hyper::Uri = url.parse().map_err(|_| PeerError::Transport)?;
    if uri.scheme_str() != Some("http") || uri.path() != "/v2/sessions" || uri.query().is_some() {
        return Err(PeerError::Transport);
    }
    let authority = uri.authority().ok_or(PeerError::Transport)?.as_str();
    if authority.contains('@') {
        return Err(PeerError::Transport);
    }
    let host = uri
        .host()
        .ok_or(PeerError::Transport)?
        .trim_start_matches('[')
        .trim_end_matches(']');
    let socket = TcpStream::connect((host, uri.port_u16().unwrap_or(80)))
        .await
        .map_err(|_| PeerError::Transport)?;
    let (mut client, connection) = http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|_| PeerError::Transport)?;
    let _connection = crate::wire::task::AbortOnDrop(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let mut request = Request::post("/v2/sessions")
        .header("host", authority)
        .header("content-type", "application/octet-stream");
    if let Some(origin) = &config.origin {
        request = request.header("origin", origin);
    }
    let mut response = client
        .send_request(
            request
                .body(Full::new(bytes::Bytes::from(hello)))
                .map_err(|_| PeerError::Transport)?,
        )
        .await
        .map_err(|_| PeerError::Transport)?;
    if !response.status().is_success() {
        return Err(PeerError::Handshake);
    }
    let mut body = Vec::new();
    while let Some(frame) = response.body_mut().frame().await {
        let frame = frame.map_err(|_| PeerError::Transport)?;
        if let Some(data) = frame.data_ref() {
            if body.len() + data.len() > 8192 {
                return Err(PeerError::Limit);
            }
            body.extend_from_slice(data);
        }
    }
    serde_json::from_slice(&body).map_err(|_| PeerError::Protocol)
}
pub(super) async fn connect(
    url: &str,
    hello: Vec<u8>,
    config: &PeerConfig,
) -> Result<(SocketSink, SocketStream), PeerError> {
    let descriptor = bootstrap(url, hello, config).await?;
    if descriptor.idle_timeout_ms == 0 || descriptor.idle_timeout_ms > 10_800_000 {
        return Err(PeerError::Protocol);
    }
    let idle_timeout = Duration::from_millis(descriptor.idle_timeout_ms);
    // Both subjects must be concrete siblings in the versioned session namespace.
    let route = descriptor
        .input
        .strip_prefix("fw.v2.")
        .and_then(|v| v.strip_suffix(".in"))
        .ok_or(PeerError::Protocol)?;
    if route.len() != 48
        || !route.bytes().all(|b| b.is_ascii_hexdigit())
        || descriptor.output != format!("fw.v2.{route}.out")
    {
        return Err(PeerError::Protocol);
    }
    let (dead, mut died) = watch::channel(false);
    let client = async_nats::ConnectOptions::with_token(descriptor.token)
        .subscription_capacity(config.event_queue)
        .client_capacity(config.write_queue)
        .max_reconnects(1)
        .event_callback(move |event| {
            let dead = dead.clone();
            async move {
                if matches!(
                    event,
                    async_nats::Event::Disconnected
                        | async_nats::Event::Closed
                        | async_nats::Event::SlowConsumer(_)
                        | async_nats::Event::ServerError(_)
                ) {
                    dead.send_replace(true);
                }
            }
        })
        .connect(&descriptor.url)
        .await
        .map_err(|_| PeerError::Transport)?;
    let mut subscription = client
        .subscribe(descriptor.output)
        .await
        .map_err(|_| PeerError::Transport)?;
    client.flush().await.map_err(|_| PeerError::Transport)?;
    let mut headers = HeaderMap::new();
    headers.insert("Framework-Sequence", "1");
    headers.insert("Framework-Control", "ready");
    client
        .publish_with_headers(descriptor.input.clone(), headers, bytes::Bytes::new())
        .await
        .map_err(|_| PeerError::Transport)?;
    let writing_client = client.clone();
    let input = descriptor.input;
    let writes = futures_util::sink::unfold(
        (writing_client, input, 1u64),
        |(client, input, sent), message| async move {
            let (control, payload) = match message {
                Message::Binary(b) => (None, b),
                Message::Pong(b) => (Some("pong"), b),
                Message::Close(_) => (Some("close"), bytes::Bytes::new()),
                _ => return Err(PeerError::Protocol),
            };
            if client.connection_state() != async_nats::connection::State::Connected {
                return Err(PeerError::Closed);
            }
            let next = sent.checked_add(1).ok_or(PeerError::Limit)?;
            let mut headers = HeaderMap::new();
            headers.insert("Framework-Sequence", next.to_string().as_str());
            if let Some(control) = control {
                headers.insert("Framework-Control", control);
            }
            client
                .publish_with_headers(input.clone(), headers, payload)
                .await
                .map_err(|_| PeerError::Transport)?;
            if control == Some("close") {
                client.flush().await.map_err(|_| PeerError::Transport)?;
            }
            Ok((client, input, next))
        },
    );
    let (incoming, receiver) = mpsc::channel::<Result<Message, PeerError>>(config.event_queue);
    let max = config.max_message_bytes;
    let task = crate::wire::task::AbortOnDrop(tokio::spawn(async move {
        let mut received = 0u64;
        loop {
            if *died.borrow() {
                break;
            }
            tokio::select! {
                _ = died.changed() => break,
                message = timeout(idle_timeout,subscription.next()) => {
                    let Ok(Some(message)) = message else { break; };
                    let Some(headers) = message.headers.as_ref() else { break; };
                    let sequence = headers.get("Framework-Sequence").and_then(|v| v.as_str().parse::<u64>().ok());
                    if sequence != received.checked_add(1) || headers.get("Framework-Sequence").map(|v| v.as_str()) != sequence.map(|v|v.to_string()).as_deref() || message.payload.len() > max { break; }
                    received = sequence.unwrap_or(0);
                    let message = match headers.get("Framework-Control").map(|v| v.as_str()) {
                        None => Message::Binary(message.payload), Some("ping") if message.payload.len() == 8 => Message::Ping(message.payload), _ => break,
                    };
                    if incoming.try_send(Ok(message)).is_err() { break; }
                }
            }
        }
        // A terminal error is observed through channel closure even if it is full.
    }));
    let stream =
        futures_util::stream::unfold((receiver, task), |(mut receiver, task)| async move {
            receiver
                .recv()
                .await
                .map(|message| (message, (receiver, task)))
        });
    Ok((Box::pin(writes), Box::pin(stream)))
}
