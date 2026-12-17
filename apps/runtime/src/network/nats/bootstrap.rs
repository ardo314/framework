use super::*;
use crate::network::server::SessionLease;
use axum::{
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap as HttpHeaders, StatusCode},
    response::IntoResponse,
};
use serde_json::json;
use tokio::sync::mpsc;
fn origin(service: &Service, headers: &HttpHeaders) -> Result<Option<String>, StatusCode> {
    match headers.get("origin") {
        None => Ok(None),
        Some(value) => {
            let value = value.to_str().map_err(|_| StatusCode::FORBIDDEN)?;
            if service
                .host
                .config
                .allowed_origins
                .iter()
                .any(|o| o == value)
            {
                Ok(Some(value.to_owned()))
            } else {
                Err(StatusCode::FORBIDDEN)
            }
        }
    }
}
fn cors(
    mut response: axum::response::Response,
    origin: Option<String>,
) -> axum::response::Response {
    response
        .headers_mut()
        .insert("cache-control", "no-store".parse().expect("static header"));
    if let Some(origin) = origin {
        if let Ok(value) = origin.parse() {
            response
                .headers_mut()
                .insert("access-control-allow-origin", value);
        }
        response
            .headers_mut()
            .insert("vary", "Origin".parse().expect("static header"));
        response.headers_mut().insert(
            "access-control-allow-methods",
            "POST, OPTIONS".parse().expect("static header"),
        );
        response.headers_mut().insert(
            "access-control-allow-headers",
            "content-type".parse().expect("static header"),
        );
    }
    response
}
pub(super) async fn preflight(
    State(service): State<Arc<Service>>,
    headers: HttpHeaders,
) -> axum::response::Response {
    match origin(&service, &headers) {
        Ok(o) => cors(StatusCode::NO_CONTENT.into_response(), o),
        Err(s) => s.into_response(),
    }
}
pub(super) async fn bootstrap(
    State(service): State<Arc<Service>>,
    headers: HttpHeaders,
    body: Body,
) -> axum::response::Response {
    let origin = match origin(&service, &headers) {
        Ok(o) => o,
        Err(s) => return s.into_response(),
    };
    let response = bootstrap_inner(service, origin.is_some(), body).await;
    cors(response, origin)
}
async fn bootstrap_inner(
    service: Arc<Service>,
    browser: bool,
    body: Body,
) -> axum::response::Response {
    let host = service.host.clone();
    if *service.dead.borrow() || host.closing.load(Ordering::Acquire) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let Ok(slot) = host.slots.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(Ok(bytes)) = timeout(
        host.config.handshake_timeout,
        to_bytes(body, host.config.max_message_bytes),
    )
    .await
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(request) = host.protocol.decode(&bytes) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (output, outgoing) = mpsc::channel(host.config.output_queue);
    let (kill, killed) = watch::channel(false);
    let (id, reply) = match host.authenticate(&request, browser, output.clone(), kill.clone()) {
        Ok(value) => value,
        Err(error) => {
            return match host
                .protocol
                .error(&request, error)
                .and_then(|reply| host.protocol.encode(&reply))
            {
                Ok(bytes) => (
                    StatusCode::UNAUTHORIZED,
                    [("content-type", "application/cbor")],
                    bytes,
                )
                    .into_response(),
                Err(_) => StatusCode::UNAUTHORIZED.into_response(),
            };
        }
    };
    let lease = SessionLease {
        host: host.clone(),
        id: Some(id.clone()),
    };
    let mut random = [0; 48];
    if getrandom::fill(&mut random).is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let token = crate::network::bulk::hex(&random[..24]);
    let route = crate::network::bulk::hex(&random[24..]);
    let input = format!("fw.v2.{route}.in");
    let target = format!("fw.v2.{route}.out");
    let Ok(incoming) = service.client.subscribe(input.clone()).await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if service.client.flush().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let native_only = host
        .state
        .lock()
        .ok()
        .and_then(|state| {
            state.sessions.get(&id).map(|s| {
                s.capabilities
                    .contains(&crate::network::Capability::Execute)
            })
        })
        .unwrap_or(false);
    let ticket = Arc::new(Ticket {
        route,
        claimed: AtomicBool::new(false),
        native_only,
        owner: Mutex::new(None),
        kill,
    });
    if let Ok(mut tickets) = service.tickets.lock() {
        tickets.insert(token.clone(), ticket);
    } else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let descriptor = json!({"url":service.config.client_url.as_ref().unwrap_or(&service.config.url),"browser_url":service.config.browser_url,"token":token,"input":input,"output":target,"idle_timeout_ms":(service.config.heartbeat_interval() * 3 + host.config.io_timeout).as_millis()});
    let worker = service.clone();
    tokio::spawn(async move {
        let _slot = slot;
        let _lease = lease;
        session(
            worker.clone(),
            id,
            target,
            reply,
            incoming,
            output,
            outgoing,
            killed,
        )
        .await;
        if let Ok(mut tickets) = worker.tickets.lock() {
            tickets.remove(&token);
        }
    });
    axum::Json(descriptor).into_response()
}
