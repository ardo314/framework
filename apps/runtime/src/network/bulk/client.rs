use super::*;
use crate::network::PeerError;
use http_body_util::Full;
use hyper::{Request, client::conn::http1};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

struct UploadBytes {
    data: Bytes,
    _slot: OwnedSemaphorePermit,
}
impl AsRef<[u8]> for UploadBytes {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

/// Native HTTP/1 adapter shares the existing host listener; TLS remains the embedding boundary.
#[derive(Clone)]
pub(crate) struct Client {
    authority: String,
    address: (String, u16),
    session: String,
    origin: Option<String>,
    max: usize,
    ttl: Duration,
    slots: Arc<Semaphore>,
}
pub(crate) struct Withdrawal {
    client: Arc<Client>,
    token: Option<Vec<u8>>,
}
impl Withdrawal {
    pub fn new(client: Arc<Client>, envelope: &Envelope) -> Result<Self, PeerError> {
        let (token, _) = descriptor(envelope, client.max).map_err(|_| PeerError::Protocol)?;
        Ok(Self {
            client,
            token: Some(token),
        })
    }
    pub fn disarm(&mut self) {
        self.token = None;
    }
}
impl Drop for Withdrawal {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            let client = self.client.clone();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let _ = timeout(
                        client.ttl,
                        client.request("DELETE", &token, Bytes::new(), &[]),
                    )
                    .await;
                });
            }
        }
    }
}
impl Client {
    pub fn new(
        url: &str,
        session: &[u8],
        config: &crate::network::PeerConfig,
    ) -> Result<Self, PeerError> {
        let uri: hyper::Uri = url.parse().map_err(|_| PeerError::Transport)?;
        if uri.scheme_str() != Some("ws") {
            return Err(PeerError::Transport);
        }
        let authority = uri
            .authority()
            .ok_or(PeerError::Transport)?
            .as_str()
            .to_owned();
        let host = uri
            .host()
            .ok_or(PeerError::Transport)?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        Ok(Self {
            authority,
            address: (host, uri.port_u16().unwrap_or(80)),
            session: hex(session),
            origin: config.origin.clone(),
            max: config.max_bulk_bytes,
            ttl: config.request_timeout,
            slots: Arc::new(Semaphore::new(config.max_transfers)),
        })
    }
    async fn request(
        &self,
        method: &str,
        token: &[u8],
        body: Bytes,
        fields: &[(&str, String)],
    ) -> Result<
        (
            hyper::Response<hyper::body::Incoming>,
            crate::network::task::AbortOnDrop,
        ),
        PeerError,
    > {
        let socket = TcpStream::connect((self.address.0.as_str(), self.address.1))
            .await
            .map_err(|_| PeerError::Transport)?;
        let (mut client, connection) = http1::handshake(TokioIo::new(socket))
            .await
            .map_err(|_| PeerError::Transport)?;
        let connection = crate::network::task::AbortOnDrop(tokio::spawn(async move {
            let _ = connection.await;
        }));
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/v1/transfers/{}", hex(token)))
            .header("host", &self.authority)
            .header(SESSION, &self.session)
            .header("content-length", body.len());
        if let Some(origin) = &self.origin {
            request = request.header("origin", origin);
        }
        for (key, value) in fields {
            request = request.header(*key, value);
        }
        let response = client
            .send_request(
                request
                    .body(Full::new(body))
                    .map_err(|_| PeerError::Protocol)?,
            )
            .await
            .map_err(|_| PeerError::Transport)?;
        Ok((response, connection))
    }
    pub async fn upload(&self, envelope: Envelope) -> Result<Envelope, PeerError> {
        timeout(self.ttl, self.upload_inner(envelope))
            .await
            .map_err(|_| PeerError::Timeout)?
    }
    async fn upload_inner(&self, mut envelope: Envelope) -> Result<Envelope, PeerError> {
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| PeerError::Limit)?;
        if !allowed(&envelope) || envelope.body.len() > self.max {
            return Err(PeerError::Limit);
        }
        let token = token().map_err(|_| PeerError::Transport)?;
        let mut withdrawal = Withdrawal {
            client: Arc::new(self.clone()),
            token: Some(token.clone()),
        };
        let len = envelope.body.len();
        let data = Bytes::from(std::mem::take(&mut envelope.body));
        let hash_data = data.clone();
        let (digest, slot) =
            tokio::task::spawn_blocking(move || (hex(&Sha256::digest(&hash_data)), slot))
                .await
                .map_err(|_| PeerError::Transport)?;
        let data = Bytes::from_owner(UploadBytes { data, _slot: slot });
        let fields = [
            (HASH, digest),
            (
                WORLD,
                envelope.world.ok_or(PeerError::Protocol)?.to_string(),
            ),
            (OPERATION, envelope.operation.to_string()),
            (KIND, (envelope.kind as u8).to_string()),
        ];
        let (response, _connection) = timeout(self.ttl, self.request("PUT", &token, data, &fields))
            .await
            .map_err(|_| PeerError::Timeout)??;
        if response.status() != StatusCode::CREATED {
            return Err(if response.status() == StatusCode::PAYLOAD_TOO_LARGE {
                PeerError::Limit
            } else {
                PeerError::Transport
            });
        }
        reference(&mut envelope, token, len).map_err(|_| PeerError::Protocol)?;
        withdrawal.disarm();
        Ok(envelope)
    }
    pub async fn download(&self, mut envelope: Envelope) -> Result<Envelope, PeerError> {
        let _slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| PeerError::Limit)?;
        let (token, len) = descriptor(&envelope, self.max).map_err(|_| PeerError::Protocol)?;
        let work = async {
            let fields = [
                (
                    WORLD,
                    envelope.world.ok_or(PeerError::Protocol)?.to_string(),
                ),
                (
                    OPERATION,
                    (envelope.operation & !protocol::BULK_BIT).to_string(),
                ),
                (KIND, (envelope.kind as u8).to_string()),
                (ID, envelope.id.to_string()),
            ];
            let (response, _connection) =
                self.request("GET", &token, Bytes::new(), &fields).await?;
            if response.status() != StatusCode::OK {
                return Err(PeerError::Transport);
            }
            let expected = header(response.headers(), HASH)
                .map_err(|_| PeerError::Protocol)?
                .to_owned();
            let mut body = response.into_body();
            let mut data = Vec::new();
            data.try_reserve_exact(len).map_err(|_| PeerError::Limit)?;
            let mut hash = Sha256::new();
            while let Some(frame) = body.frame().await {
                if let Ok(chunk) = frame.map_err(|_| PeerError::Transport)?.into_data() {
                    if chunk.len() > len.saturating_sub(data.len()) {
                        return Err(PeerError::Limit);
                    }
                    hash.update(&chunk);
                    data.extend_from_slice(&chunk);
                }
            }
            if data.len() != len || hex(&hash.finalize()) != expected {
                return Err(PeerError::Protocol);
            }
            envelope.operation &= !protocol::BULK_BIT;
            if !allowed(&envelope) {
                return Err(PeerError::Protocol);
            }
            envelope.body = data;
            Ok(envelope)
        };
        timeout(self.ttl, work)
            .await
            .map_err(|_| PeerError::Timeout)?
    }
}
