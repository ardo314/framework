use framework_runtime_core::network::{
    Capability, CredentialGrant, ParticipantKind, Server, ServerConfig,
    protocol::{self, Protocol, bytes, list, op, primitive, text, tuple, types},
};
use framework_runtime_core::{BlobLimits, BlobStore, Value, WorldStore};
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper::{Request, StatusCode, client::conn::http1};
use hyper_util::rt::TokioIo;
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf, time::Duration};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{connect_async, tungstenite::Message};

struct Fixture {
    path: PathBuf,
    server: Server,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.shutdown();
        self.task.abort();
        // Router/task references may keep the store open until the runtime drains.
    }
}

#[tokio::test]
async fn websocket_session_authorizes_real_http_content_and_host_collection() {
    let path = std::env::temp_dir().join(format!("framework-blob-wire-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let mut store = WorldStore::new().unwrap();
    let world = store.create_world().unwrap();
    let token = "blob-wire-test-credential-not-a-secret-0001";
    let grant = CredentialGrant::new(
        token,
        ParticipantKind::Native,
        [world],
        [Capability::Read, Capability::Write],
    )
    .unwrap();
    let blobs = BlobStore::open(
        &path,
        BlobLimits {
            staging_lifetime: Duration::ZERO,
            ..Default::default()
        },
    )
    .unwrap();
    let server = Server::with_blobs(store, blobs, vec![grant], ServerConfig::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = server.router();
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let mut fixture = Fixture { path, server, task };
    let (mut socket, _) = connect_async(format!("ws://{address}/v1/ws"))
        .await
        .unwrap();
    let protocol = Protocol::new(1024 * 1024).unwrap();
    let hello = protocol
        .request(
            1,
            None,
            op::HELLO,
            &types(vec![
                text(),
                list(primitive("u16")),
                list(text()),
                list(primitive("u8")),
            ]),
            &tuple(vec![
                Value::String(token.into()),
                Value::List(vec![Value::U16(1)]),
                Value::List(vec![
                    Value::String(protocol::VALUE_PROFILE.into()),
                    Value::String(protocol::BULK_PROFILE.into()),
                ]),
                Value::List(vec![Value::U8(0), Value::U8(1)]),
            ]),
        )
        .unwrap();
    socket
        .send(Message::Binary(protocol.encode(&hello).unwrap().into()))
        .await
        .unwrap();
    let frame = socket.next().await.unwrap().unwrap().into_data();
    let reply = protocol.decode(&frame).unwrap();
    let values = protocol::into_tuple(
        protocol
            .decode_body(
                &types(vec![
                    bytes(),
                    list(primitive("u8")),
                    list(primitive("u64")),
                    primitive("u32"),
                    primitive("u16"),
                    text(),
                ]),
                &reply.body,
            )
            .unwrap(),
    )
    .unwrap();
    let session = protocol::bytes_value(values.first().cloned()).unwrap();
    let session = hex(&session);
    let payload = vec![0x5a; 2 * 1024 * 1024];
    let digest = hex(&Sha256::digest(&payload));
    let stream = TcpStream::connect(address).await.unwrap();
    let (mut http, connection) = http1::handshake(TokioIo::new(stream)).await.unwrap();
    let connection = tokio::spawn(async move {
        connection.await.unwrap();
    });
    let request = Request::builder()
        .method("PUT")
        .uri(format!("/v1/blobs/1/{digest}"))
        .header("host", address.to_string())
        .header("x-framework-session", &session)
        .header("content-length", payload.len())
        .body(Full::new(bytes::Bytes::from(payload)))
        .unwrap();
    let response = http.send_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    response.into_body().collect().await.unwrap();
    let request = Request::builder()
        .uri(format!("/v1/blobs/1/{digest}"))
        .header("host", address.to_string())
        .header("x-framework-session", &session)
        .header("range", "bytes=1000000-1000999")
        .body(Full::new(bytes::Bytes::new()))
        .unwrap();
    let response = http.send_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .as_ref(),
        &[0x5a; 1000]
    );
    assert_eq!(fixture.server.collect_blobs().await.unwrap(), 1);
    let request = Request::builder()
        .uri(format!("/v1/blobs/1/{digest}"))
        .header("host", address.to_string())
        .header("x-framework-session", &session)
        .body(Full::new(bytes::Bytes::new()))
        .unwrap();
    assert_eq!(
        http.send_request(request).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    drop(http);
    connection.abort();
    socket.close(None).await.unwrap();
    let cleanup = fixture.path.clone();
    fixture.server.shutdown();
    fixture.task.abort();
    // Await cancellation before releasing the content directory on Windows.
    let _ = (&mut fixture.task).await;
    drop(fixture);
    tokio::task::yield_now().await;
    let _ = fs::remove_dir_all(cleanup);
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut result, "{byte:02x}").unwrap();
    }
    result
}
