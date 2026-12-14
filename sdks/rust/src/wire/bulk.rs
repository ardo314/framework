use crate::Value;
use crate::wire::{
    PeerError,
    protocol::{self, Envelope, Kind, Protocol, ProtocolError, bytes, op, primitive, tuple, types},
};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, StatusCode, client::conn::http1};
use hyper_util::rt::TokioIo;
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use tokio::{
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};
const SESSION: &str = "x-framework-session";
const HASH: &str = "x-framework-sha256";
const WORLD: &str = "x-framework-world";
const OPERATION: &str = "x-framework-operation";
const KIND: &str = "x-framework-kind";
const ID: &str = "x-framework-id";
pub(crate) fn external(envelope: &Envelope, threshold: usize) -> bool {
    envelope.body.len() > threshold && allowed(envelope)
}
fn allowed(envelope: &Envelope) -> bool {
    matches!(
        (envelope.operation, envelope.kind),
        (op::INVOKE, Kind::Request | Kind::Reply) | (op::DISPATCH, Kind::Request | Kind::Reply)
    ) && envelope.world.is_some()
        && envelope.id != 0
}
fn failure() -> ProtocolError {
    ProtocolError::new(
        "transfer_invalid",
        "temporary transfer missing, expired or not authorized",
    )
}
pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|b| {
            [
                DIGITS[(b >> 4) as usize] as char,
                DIGITS[(b & 15) as usize] as char,
            ]
        })
        .collect()
}
fn token() -> Result<Vec<u8>, ProtocolError> {
    let mut value = vec![0; 24];
    getrandom::fill(&mut value).map_err(|_| failure())?;
    Ok(value)
}
fn shape() -> crate::schema::ValueType {
    types(vec![bytes(), primitive("u64")])
}
fn reference(envelope: &mut Envelope, token: Vec<u8>, len: usize) -> Result<(), ProtocolError> {
    envelope.operation |= protocol::BULK_BIT;
    envelope.body = Protocol::new(4096)?.encode_body(
        &shape(),
        &tuple(vec![Value::Bytes(token), Value::U64(len as u64)]),
    )?;
    Ok(())
}
pub(crate) fn descriptor(
    envelope: &Envelope,
    max: usize,
) -> Result<(Vec<u8>, usize), ProtocolError> {
    if envelope.operation & protocol::BULK_BIT == 0 {
        return Err(failure());
    }
    let mut v = protocol::into_tuple(Protocol::new(4096)?.decode_body(&shape(), &envelope.body)?)?
        .into_iter();
    let token = protocol::bytes_value(v.next())?;
    let len = usize::try_from(protocol::u64_value(v.next())?).map_err(|_| failure())?;
    if token.len() != 24 || len == 0 || len > max {
        return Err(failure());
    }
    Ok((token, len))
}

fn header<'a>(headers: &'a hyper::HeaderMap, name: &str) -> Result<&'a str, StatusCode> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)
}
mod client;
pub(crate) use client::{Client, Withdrawal};
