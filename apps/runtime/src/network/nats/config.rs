use super::*;
use serde::{Deserialize, Serialize};
/// No Debug: the service password and signing seed are secrets.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    pub url: String,
    #[serde(default)]
    pub client_url: Option<String>,
    pub browser_url: String,
    pub service_user: String,
    pub service_password: String,
    pub issuer_seed: String,
    #[serde(default = "heartbeat_default")]
    pub heartbeat_interval_ms: u64,
}
fn heartbeat_default() -> u64 {
    1000
}
impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        if let Some(url) = &self.client_url {
            let address: async_nats::ServerAddr = url.parse().map_err(|_| Error::Configuration)?;
            if !matches!(address.scheme(), "nats" | "tls")
                || address.username().is_some()
                || address.password().is_some()
            {
                return Err(Error::Configuration);
            }
        }
        let issuer =
            nkeys::KeyPair::from_seed(&self.issuer_seed).map_err(|_| Error::Configuration)?;
        let native: async_nats::ServerAddr = self.url.parse().map_err(|_| Error::Configuration)?;
        let browser: async_nats::ServerAddr =
            self.browser_url.parse().map_err(|_| Error::Configuration)?;
        if !issuer.public_key().starts_with('A')
            || self.service_user.is_empty()
            || self.service_password.is_empty()
            || !matches!(native.scheme(), "nats" | "tls")
            || !matches!(browser.scheme(), "ws" | "wss")
            || native.username().is_some()
            || native.password().is_some()
            || browser.username().is_some()
            || browser.password().is_some()
            || self.heartbeat_interval_ms == 0
            || self.heartbeat_interval_ms > 3_600_000
        {
            return Err(Error::Configuration);
        }
        Ok(())
    }
    pub(super) fn heartbeat_interval(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.heartbeat_interval_ms)
    }
}

/// Local broker configuration. The service identity is the sole bypass user;
/// every SDK connection must pass the runtime's one-use session auth callout.
pub(crate) fn broker_config(
    config: &Config,
    network: &crate::network::ServerConfig,
) -> Result<String, Error> {
    config.validate()?;
    let issuer =
        nkeys::KeyPair::from_seed(&config.issuer_seed).map_err(|_| Error::Configuration)?;
    let native: async_nats::ServerAddr = config.url.parse().map_err(|_| Error::Configuration)?;
    let browser: async_nats::ServerAddr = config
        .browser_url
        .parse()
        .map_err(|_| Error::Configuration)?;
    if native.scheme() != "nats" || browser.scheme() != "ws" {
        return Err(Error::Configuration);
    }
    // JSON strings are valid NATS configuration strings and cannot inject new
    // directives, even when a host chooses nontrivial credentials/origins.
    let text = |s: &str| serde_json::to_string(s).map_err(|_| Error::Configuration);
    Ok(format!(
        "listen: {}\nmax_payload: {}\nsystem_account: SYS\naccounts {{ SYS {{ exports: [{{stream: \"$SYS.ACCOUNT.FRAMEWORK.DISCONNECT\", accounts: [FRAMEWORK]}}] }}, FRAMEWORK {{ imports: [{{stream: {{account: SYS, subject: \"$SYS.ACCOUNT.FRAMEWORK.DISCONNECT\"}}}}], users: [{{user: {}, password: {}}}] }} }}\nauthorization {{ auth_callout {{ issuer: {}, auth_users: [{}], account: FRAMEWORK }} }}\nwebsocket {{ listen: {}, no_tls: true, allowed_origins: {} }}\n",
        text(&format!("127.0.0.1:{}", native.port()))?,
        network.max_message_bytes + 1024,
        text(&config.service_user)?,
        text(&config.service_password)?,
        text(&issuer.public_key())?,
        text(&config.service_user)?,
        text(&format!("127.0.0.1:{}", browser.port()))?,
        serde_json::to_string(&network.allowed_origins).map_err(|_| Error::Configuration)?
    ))
}
