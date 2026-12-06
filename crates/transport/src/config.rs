use framework_runtime_core::WorldId;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fmt, time::Duration};

/// Negotiated coarse permissions, checked on every operation by the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Capability {
    Read = 0,
    Write = 1,
    InstallSchema = 2,
    Execute = 3,
    Lifecycle = 4,
}
impl Capability {
    pub(crate) fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Read),
            1 => Some(Self::Write),
            2 => Some(Self::InstallSchema),
            3 => Some(Self::Execute),
            4 => Some(Self::Lifecycle),
            _ => None,
        }
    }
}
/// Host-issued credential classification; client claims never grant native execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
        if !(32..=512).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()) {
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

/// Local transport bounds. Application value limits remain separate.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub max_message_bytes: usize,
    pub max_sessions: usize,
    pub max_worlds: usize,
    pub output_queue: usize,
    pub revision_handles: usize,
    pub max_query_results: usize,
    pub handshake_timeout: Duration,
    pub io_timeout: Duration,
    /// Ping interval; a matching Pong must arrive before the following interval.
    pub heartbeat_interval: Duration,
    /// Exact permitted browser Origin strings. Empty rejects every supplied Origin.
    pub allowed_origins: Vec<String>,
}
impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            max_message_bytes: 1024 * 1024,
            max_sessions: 64,
            max_worlds: 64,
            output_queue: 16,
            revision_handles: 256,
            max_query_results: 128,
            handshake_timeout: Duration::from_secs(5),
            io_timeout: Duration::from_secs(10),
            heartbeat_interval: Duration::from_secs(15),
            allowed_origins: Vec::new(),
        }
    }
}
impl ServerConfig {
    pub(crate) fn validate(&self) -> Result<(), ConfigError> {
        if !(4096..=16 * 1024 * 1024).contains(&self.max_message_bytes)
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
            || self.handshake_timeout.is_zero()
            || self.io_timeout.is_zero()
            || self.heartbeat_interval.is_zero()
            || [
                self.handshake_timeout,
                self.io_timeout,
                self.heartbeat_interval,
            ]
            .iter()
            .any(|d| *d > Duration::from_secs(3600))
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
