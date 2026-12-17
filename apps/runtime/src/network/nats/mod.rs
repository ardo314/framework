//! Core NATS sessions. Broker permissions isolate each duplex session; world
//! authorization and execution ownership remain in the authoritative host.
use super::{state::Host, task::AbortOnDrop};
use async_nats::Client;
use axum::{Router, routing::post};
use futures_util::StreamExt;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{sync::watch, time::timeout};

const AUTH: &str = "$SYS.REQ.USER.AUTH";
const DISCONNECT: &str = "$SYS.ACCOUNT.FRAMEWORK.DISCONNECT";
const SEQUENCE: &str = "Framework-Sequence";
const CONTROL: &str = "Framework-Control";

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("invalid NATS service configuration")]
    Configuration,
    #[error("NATS service connection failed")]
    Connection,
}

struct Ticket {
    route: String,
    claimed: AtomicBool,
    native_only: bool,
    owner: Mutex<Option<(String, u64)>>,
    kill: watch::Sender<bool>,
}
struct Service {
    host: Arc<Host>,
    config: Config,
    client: Client,
    issuer: nkeys::KeyPair,
    tickets: Mutex<BTreeMap<String, Arc<Ticket>>>,
    dead: watch::Receiver<bool>,
}
pub(crate) struct Transport {
    service: Arc<Service>,
    _task: AbortOnDrop,
}
impl Transport {
    pub async fn start(server: &crate::network::Server, config: Config) -> Result<Self, Error> {
        config.validate()?;
        let issuer =
            nkeys::KeyPair::from_seed(&config.issuer_seed).map_err(|_| Error::Configuration)?;
        if !issuer.public_key().starts_with('A')
            || config.service_user.is_empty()
            || config.service_password.is_empty()
            || !config.browser_url.starts_with("ws")
        {
            return Err(Error::Configuration);
        }
        let (dead, receiver) = watch::channel(false);
        let callback_dead = dead.clone();
        let client = async_nats::ConnectOptions::with_user_and_password(
            config.service_user.clone(),
            config.service_password.clone(),
        )
        .subscription_capacity(server.host.config.output_queue)
        .client_capacity(server.host.config.output_queue)
        .max_reconnects(1)
        .event_callback(move |event| {
            let dead = callback_dead.clone();
            async move {
                if matches!(
                    event,
                    async_nats::Event::Disconnected
                        | async_nats::Event::Closed
                        | async_nats::Event::ServerError(_)
                ) {
                    dead.send_replace(true);
                }
                // Subscription overflow is local to one input subject. Its
                // sequence gap (or missing heartbeat) retires that session.
                // Lost auth/advisory messages likewise have bounded handshake
                // and heartbeat fallbacks; one noisy peer must not stop all worlds.
            }
        })
        .connect(&config.url)
        .await
        .map_err(|_| Error::Connection)?;
        if client.server_info().max_payload < server.host.config.max_message_bytes + 1024 {
            return Err(Error::Configuration);
        }
        let mut auth = client
            .subscribe(AUTH)
            .await
            .map_err(|_| Error::Connection)?;
        let mut disconnects = client
            .subscribe(DISCONNECT)
            .await
            .map_err(|_| Error::Connection)?;
        client.flush().await.map_err(|_| Error::Connection)?;
        let service = Arc::new(Service {
            host: server.host.clone(),
            config,
            client,
            issuer,
            tickets: Mutex::new(BTreeMap::new()),
            dead: receiver,
        });
        let worker = service.clone();
        let task = tokio::spawn(async move {
            loop {
                // Auth requests arrive only from the trusted broker's protected
                // auth account. Still verify the server's signed JWT and audience.
                tokio::select! {
                    message = auth.next() => {
                        let Some(message) = message else { break; };
                        if let (Some(reply), Ok(response)) = (message.reply.clone(), worker.authorize(&message.payload)) {
                            if !matches!(timeout(worker.host.config.io_timeout, worker.client.publish(reply, response.into())).await,Ok(Ok(()))) { break; }
                        }
                    }
                    message = disconnects.next() => {
                        let Some(message) = message else { break; };
                        worker.disconnected(&message.payload);
                    }
                }
            }
            dead.send_replace(true);
        });
        Ok(Self {
            service,
            _task: AbortOnDrop(task),
        })
    }
    pub fn router(&self) -> Router {
        Router::new()
            .route("/v2/sessions", post(bootstrap).options(preflight))
            .with_state(self.service.clone())
    }
    pub fn status(&self) -> watch::Receiver<bool> {
        self.service.dead.clone()
    }
}

mod auth;
mod bootstrap;
mod config;
mod session;
use bootstrap::{bootstrap, preflight};
pub(crate) use config::{Config, broker_config};
use session::session;
