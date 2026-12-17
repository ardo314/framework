use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};
fn now() -> Result<u64, Error> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| Error::Configuration)
}
fn sign(key: &nkeys::KeyPair, payload: serde_json::Value) -> Result<String, Error> {
    let header = B64.encode(br#"{"typ":"JWT","alg":"ed25519-nkey"}"#);
    let data = serde_json::to_vec(&payload).map_err(|_| Error::Configuration)?;
    let input = format!("{header}.{}", B64.encode(data));
    let signature = key
        .sign(input.as_bytes())
        .map_err(|_| Error::Configuration)?;
    Ok(format!("{input}.{}", B64.encode(signature)))
}
impl Service {
    pub(super) fn disconnected(&self, raw: &[u8]) {
        if raw.len() > 16384 {
            return;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(raw) else {
            return;
        };
        let (Some(server), Some(client)) = (
            value["server"]["id"].as_str(),
            value["client"]["id"].as_u64(),
        ) else {
            return;
        };
        if let Ok(tickets) = self.tickets.lock() {
            for ticket in tickets.values() {
                if ticket.owner.lock().ok().is_some_and(|owner| {
                    owner
                        .as_ref()
                        .is_some_and(|(id, cid)| id == server && *cid == client)
                }) {
                    ticket.kill.send_replace(true);
                    break;
                }
            }
        }
    }
    pub(super) fn authorize(&self, raw: &[u8]) -> Result<String, Error> {
        if raw.len() > 16384 || *self.dead.borrow() {
            return Err(Error::Connection);
        }
        let jwt = std::str::from_utf8(raw).map_err(|_| Error::Configuration)?;
        let (input, sig) = jwt.rsplit_once('.').ok_or(Error::Configuration)?;
        let (header, payload) = input.split_once('.').ok_or(Error::Configuration)?;
        let header: serde_json::Value =
            serde_json::from_slice(&B64.decode(header).map_err(|_| Error::Configuration)?)
                .map_err(|_| Error::Configuration)?;
        if header["alg"] != "ed25519-nkey" {
            return Err(Error::Configuration);
        }
        let claims: serde_json::Value =
            serde_json::from_slice(&B64.decode(payload).map_err(|_| Error::Configuration)?)
                .map_err(|_| Error::Configuration)?;
        let server = claims["iss"].as_str().ok_or(Error::Configuration)?;
        if !server.starts_with('N')
            || claims["aud"] != "nats-authorization-request"
            || claims["nats"]["server_id"]["id"] != server
        {
            return Err(Error::Configuration);
        }
        nkeys::KeyPair::from_public_key(server)
            .map_err(|_| Error::Configuration)?
            .verify(
                input.as_bytes(),
                &B64.decode(sig).map_err(|_| Error::Configuration)?,
            )
            .map_err(|_| Error::Configuration)?;
        let user = claims["nats"]["user_nkey"]
            .as_str()
            .ok_or(Error::Configuration)?;
        let token = claims["nats"]["connect_opts"]["auth_token"]
            .as_str()
            .unwrap_or("");
        let ticket = self
            .tickets
            .lock()
            .map_err(|_| Error::Connection)?
            .get(token)
            .cloned();
        let timestamp = now()?;
        let mut response = json!({"iat":timestamp,"iss":self.issuer.public_key(),"sub":user,"aud":server,"nats":{"type":"authorization_response","version":2}});
        if let Some(ticket) = ticket.filter(|t| !t.claimed.swap(true, Ordering::AcqRel)) {
            let client = claims["nats"]["client_info"]["id"]
                .as_u64()
                .ok_or(Error::Configuration)?;
            *ticket.owner.lock().map_err(|_| Error::Connection)? =
                Some((server.to_owned(), client));
            let jwt = sign(
                &self.issuer,
                json!({"iat":timestamp,"iss":self.issuer.public_key(),"sub":user,"aud":"FRAMEWORK","nats":{
                    "type":"user","version":2,
                    "pub":{"allow":[format!("fw.v2.{}.in",ticket.route)]},
                    "sub":{"allow":[format!("fw.v2.{}.out",ticket.route)]},
                    "subs":1,"data":-1,"payload":self.host.config.max_message_bytes + 1024,
                    "allowed_connection_types":if ticket.native_only { vec!["STANDARD"] } else { vec!["STANDARD", "WEBSOCKET"] }
                }}),
            )?;
            response["nats"]["jwt"] = jwt.into();
        } else {
            response["nats"]["error"] = "session credential invalid or already used".into();
        }
        sign(&self.issuer, response)
    }
}
