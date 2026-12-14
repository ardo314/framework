use crate::WorldId;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fmt, time::Duration};

/// Negotiated coarse permissions, checked on every operation by the server.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
#[repr(u8)]
pub enum Capability {
    Read = 0,
    Write = 1,
    InstallSchema = 2,
    Execute = 3,
    Lifecycle = 4,
    /// Call existing native implementations; this does not permit registration.
    Invoke = 5,
}
impl Capability {
    pub(crate) fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Read),
            1 => Some(Self::Write),
            2 => Some(Self::InstallSchema),
            3 => Some(Self::Execute),
            4 => Some(Self::Lifecycle),
            5 => Some(Self::Invoke),
            _ => None,
        }
    }
}
/// Host-issued credential classification; client claims never grant native execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ParticipantKind {
    Native,
    Browser,
}

/// Explicit grants from the embedding host. Raw bearer credentials are not retained.
#[derive(Clone)]
pub struct CredentialGrant {
    pub(crate) digest: [u8; 32],
    pub(crate) kind: ParticipantKind,
    pub(crate) worlds: BTreeSet<WorldId>,
    pub(crate) capabilities: BTreeSet<Capability>,
}
impl fmt::Debug for CredentialGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialGrant")
            .field("kind", &self.kind)
            .field("worlds", &self.worlds)
            .field("capabilities", &self.capabilities)
            .finish_non_exhaustive()
    }
}
impl CredentialGrant {
    /// Hashes a host-issued opaque token and scopes it to exact existing worlds.
    /// Browser grants cannot include Execute, even when used without an Origin header.
    pub fn new(
        token: &str,
        kind: ParticipantKind,
        worlds: impl IntoIterator<Item = WorldId>,
        capabilities: impl IntoIterator<Item = Capability>,
    ) -> Result<Self, ConfigError> {
        if !valid_token(token) {
            return Err(ConfigError::Invalid(
                "credentials require 32..512 non-whitespace ASCII bytes",
            ));
        }
        let capabilities: BTreeSet<_> = capabilities.into_iter().collect();
        if kind == ParticipantKind::Browser && capabilities.contains(&Capability::Execute) {
            return Err(ConfigError::Invalid(
                "browser credentials cannot grant execution",
            ));
        }
        Ok(Self {
            digest: Sha256::digest(token.as_bytes()).into(),
            kind,
            worlds: worlds.into_iter().collect(),
            capabilities,
        })
    }
}
pub(crate) fn valid_token(token: &str) -> bool {
    (32..=512).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic())
}

/// Local transport bounds. Application value limits remain separate.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub max_message_bytes: usize,
    /// Maximum encoded finite operation body, distinct from WebSocket frame size.
    pub max_bulk_bytes: usize,
    /// Reserved bytes across uploads, downloads and slow HTTP consumers.
    pub bulk_total_bytes: usize,
    pub max_transfers: usize,
    pub transfer_ttl: Duration,
    pub max_sessions: usize,
    pub max_worlds: usize,
    pub output_queue: usize,
    pub revision_handles: usize,
    pub max_query_results: usize,
    /// Total active subscriptions, including terminal notifications awaiting delivery.
    pub max_subscriptions: usize,
    pub subscriptions_per_session: usize,
    /// Unsent frames per subscription; overflow terminates the feed.
    pub subscription_queue: usize,
    /// Effective payload cap is also clamped to half the assembled message limit.
    pub max_event_bytes: usize,
    pub max_streams: usize,
    /// Total introduced handles per invocation, including retired handles.
    pub streams_per_call: usize,
    pub stream_window: u16,
    pub max_stream_item_bytes: usize,
    pub handshake_timeout: Duration,
    pub io_timeout: Duration,
    /// Ping interval; a matching Pong must arrive before the following interval.
    pub heartbeat_interval: Duration,
    /// Includes cancelled work awaiting acknowledgement.
    pub max_calls: usize,
    pub calls_per_caller: usize,
    pub calls_per_callee: usize,
    pub max_call_duration: Duration,
    pub cancellation_grace: Duration,
    pub call_poll_interval: Duration,
    /// Exact permitted browser Origin strings. Empty rejects every supplied Origin.
    pub allowed_origins: Vec<String>,
}
impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            max_message_bytes: 1024 * 1024,
            max_bulk_bytes: 64 * 1024 * 1024,
            bulk_total_bytes: 128 * 1024 * 1024,
            max_transfers: 8,
            transfer_ttl: Duration::from_secs(60),
            max_sessions: 64,
            max_worlds: 64,
            output_queue: 16,
            revision_handles: 256,
            max_query_results: 128,
            max_subscriptions: 256,
            subscriptions_per_session: 16,
            subscription_queue: 8,
            max_event_bytes: 16 * 1024,
            max_streams: 256,
            streams_per_call: 16,
            stream_window: 8,
            max_stream_item_bytes: 64 * 1024,
            handshake_timeout: Duration::from_secs(5),
            io_timeout: Duration::from_secs(10),
            heartbeat_interval: Duration::from_secs(15),
            max_calls: 256,
            calls_per_caller: 32,
            calls_per_callee: 64,
            max_call_duration: Duration::from_secs(30),
            cancellation_grace: Duration::from_secs(5),
            call_poll_interval: Duration::from_millis(10),
            allowed_origins: Vec::new(),
        }
    }
}
impl ServerConfig {
    /// Validates admission, queue, payload and timeout bounds before host startup.
    ///
    /// # Errors
    /// Returns a configuration error for zero or unsupported resource limits.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !(4096..=16 * 1024 * 1024).contains(&self.max_message_bytes)
            || self.max_bulk_bytes < self.max_message_bytes
            || self.max_bulk_bytes > 2 * 1024 * 1024 * 1024
            || self.bulk_total_bytes < self.max_bulk_bytes
            || self.bulk_total_bytes > u32::MAX as usize
            || self.bulk_total_bytes > tokio::sync::Semaphore::MAX_PERMITS
            || !(1..=256).contains(&self.max_transfers)
            || self.transfer_ttl.is_zero()
            || self.transfer_ttl > Duration::from_secs(3600)
            || self.max_sessions == 0
            || self.max_sessions > 4096
            || self.max_worlds == 0
            || self.max_worlds > 4096
            || self.output_queue == 0
            || self.output_queue > 1024
            || self.revision_handles == 0
            || self.revision_handles > 4096
            || self.max_query_results == 0
            || self.max_query_results > 4096
            || self.max_subscriptions == 0
            || self.max_subscriptions > 4096
            || self.subscriptions_per_session == 0
            || self.subscriptions_per_session > self.max_subscriptions
            || self.subscription_queue == 0
            || self.subscription_queue > 1024
            || self.max_event_bytes == 0
            || self.max_event_bytes > 256 * 1024
            || self.max_streams == 0
            || self.max_streams > 4096
            || self.streams_per_call == 0
            || self.streams_per_call > self.max_streams
            || self.stream_window == 0
            || self.stream_window > 256
            || self.max_stream_item_bytes == 0
            || self.max_stream_item_bytes > 1024 * 1024
            || self.handshake_timeout.is_zero()
            || self.io_timeout.is_zero()
            || self.heartbeat_interval.is_zero()
            || self.max_calls == 0
            || self.max_calls > 4096
            || self.calls_per_caller == 0
            || self.calls_per_caller > self.max_calls
            || self.calls_per_callee == 0
            || self.calls_per_callee > self.max_calls
            || [
                self.handshake_timeout,
                self.io_timeout,
                self.heartbeat_interval,
                self.max_call_duration,
                self.cancellation_grace,
                self.call_poll_interval,
            ]
            .iter()
            .any(|d| d.is_zero() || *d > Duration::from_secs(3600))
        {
            return Err(ConfigError::Invalid("invalid transport resource limits"));
        }
        Ok(())
    }
}

/// Host configuration/startup errors, without secret-bearing diagnostics.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("operating-system entropy unavailable")]
    Entropy,
    #[error("transport metadata unavailable")]
    Metadata,
}
