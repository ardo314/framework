//! Independent SDK against the standalone runtime and a real isolated NATS broker.
#[path = "../../../tools/testing/runtime.rs"]
#[allow(dead_code)]
mod runtime;
use framework_sdk::{
    Capability, Value,
    protocol::{self, op},
    wire::{Peer, PeerConfig},
};
use serde_json::json;
use std::{
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Broker {
    child: Child,
    directory: std::path::PathBuf,
    config: serde_json::Value,
}
impl Broker {
    async fn start() -> Self {
        let key = nkeys::KeyPair::new_account();
        let directory = std::env::temp_dir().join(format!(
            "framework-nats-{}-{}",
            std::process::id(),
            key.public_key()
        ));
        std::fs::create_dir(&directory).unwrap();
        let conf = format!(
            r#"
listen: "127.0.0.1:-1"
system_account: SYS
accounts {{ SYS {{ exports: [{{stream: "$SYS.ACCOUNT.FRAMEWORK.DISCONNECT", accounts: [FRAMEWORK]}}] }}, FRAMEWORK {{ imports: [{{stream: {{account: SYS, subject: "$SYS.ACCOUNT.FRAMEWORK.DISCONNECT"}}}}], users: [{{user: runtime, password: "test-runtime-password"}}] }} }}
authorization {{ auth_callout {{ issuer: "{}", auth_users: [runtime], account: FRAMEWORK }} }}
max_payload: 1049600
"#,
            key.public_key()
        );
        std::fs::write(directory.join("nats.conf"), conf).unwrap();
        let binary = std::env::var_os("NATS_SERVER_BIN").unwrap_or_else(|| "nats-server".into());
        let child = Command::new(binary)
            .arg("-c")
            .arg(directory.join("nats.conf"))
            .arg("--ports_file_dir")
            .arg(&directory)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                std::fs::File::create(directory.join("nats.log")).unwrap(),
            ))
            .spawn()
            .expect("install nats-server or set NATS_SERVER_BIN");
        let mut broker = Self {
            child,
            directory,
            config: json!({"browser_url":"ws://127.0.0.1:9222","service_user":"runtime","service_password":"test-runtime-password","issuer_seed":key.seed().unwrap()}),
        };
        let addresses = runtime::broker_addresses(&mut broker.child, &broker.directory)
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "broker startup: {error}: {}",
                    std::fs::read_to_string(broker.directory.join("nats.log")).unwrap()
                )
            });
        broker.config["url"] = addresses["nats"][0].clone();
        broker
    }
}
impl Drop for Broker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // This fixture owns this exact freshly created directory; no computed
        // parent or workspace tree is recursively removed.
        let _ = std::fs::remove_file(self.directory.join("nats.conf"));
        let _ = std::fs::remove_file(self.directory.join("nats.log"));
        if let Ok(entries) = std::fs::read_dir(&self.directory) {
            for entry in entries.flatten() {
                if entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "ports")
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        let _ = std::fs::remove_dir(&self.directory);
    }
}

async fn ticket(url: &str, token: &str) -> serde_json::Value {
    use http_body_util::{BodyExt, Full};
    let protocol = protocol::Protocol::new(1024 * 1024).unwrap();
    let hello = protocol
        .request(
            1,
            None,
            op::HELLO,
            &protocol::types(vec![
                protocol::text(),
                protocol::list(protocol::primitive("u16")),
                protocol::list(protocol::text()),
                protocol::list(protocol::primitive("u8")),
            ]),
            &protocol::tuple(vec![
                Value::String(token.into()),
                Value::List(vec![Value::U16(1)]),
                Value::List(vec![Value::String(protocol::VALUE_PROFILE.into())]),
                Value::List(vec![Value::U8(0), Value::U8(1)]),
            ]),
        )
        .unwrap();
    let uri: hyper::Uri = url.parse().unwrap();
    let socket = tokio::net::TcpStream::connect((uri.host().unwrap(), uri.port_u16().unwrap()))
        .await
        .unwrap();
    let (mut client, connection) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(socket))
            .await
            .unwrap();
    let connection = tokio::spawn(async move {
        let _ = connection.await;
    });
    let request = hyper::Request::post("/v2/sessions")
        .header("host", uri.authority().unwrap().as_str())
        .body(Full::new(bytes::Bytes::from(
            protocol.encode(&hello).unwrap(),
        )))
        .unwrap();
    let response = client.send_request(request).await.unwrap();
    assert_eq!(response.status(), 200);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let descriptor = serde_json::from_slice(&bytes).unwrap();
    connection.abort();
    descriptor
}

#[tokio::test]
async fn broker_enforces_one_use_tokens_and_private_subjects() {
    use futures_util::StreamExt;
    let broker = Broker::start().await;
    let token = "test-nats-native-credential-00000000000001";
    let mut runtime = runtime::Runtime::start_with_nats(
        &[],
        1,
        vec![runtime::grant(
            token,
            "native",
            &[1],
            &[Capability::Read, Capability::Write],
        )],
        json!({}),
        Some(broker.config.clone()),
    )
    .await
    .unwrap();
    let a = ticket(&runtime.url, token).await;
    let b = ticket(&runtime.url, token).await;
    let (errors, mut error_count) = tokio::sync::mpsc::channel(8);
    let client = async_nats::ConnectOptions::with_token(a["token"].as_str().unwrap().into())
        .event_callback(move |event| {
            let errors = errors.clone();
            async move {
                if matches!(event, async_nats::Event::ServerError(_)) {
                    let _ = errors.try_send(());
                }
            }
        })
        .connect(a["url"].as_str().unwrap())
        .await
        .unwrap();
    assert!(
        async_nats::ConnectOptions::with_token(a["token"].as_str().unwrap().into())
            .connect(a["url"].as_str().unwrap())
            .await
            .is_err(),
        "a second connection must not reuse a ticket"
    );
    let mut output = client
        .subscribe(a["output"].as_str().unwrap().to_owned())
        .await
        .unwrap();
    client.flush().await.unwrap();
    let mut headers = async_nats::HeaderMap::new();
    headers.insert("Framework-Sequence", "1");
    headers.insert("Framework-Control", "ready");
    client
        .publish_with_headers(
            a["input"].as_str().unwrap().to_owned(),
            headers,
            bytes::Bytes::new(),
        )
        .await
        .unwrap();
    let hello = tokio::time::timeout(Duration::from_secs(2), output.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        hello
            .headers
            .unwrap()
            .get("Framework-Sequence")
            .unwrap()
            .as_str(),
        "1"
    );
    // Both forged replies and traffic to another session must be denied by the
    // broker, even when both sessions have the same Framework credential.
    for subject in [a["output"].as_str().unwrap(), b["input"].as_str().unwrap()] {
        client
            .publish(subject.to_owned(), bytes::Bytes::from_static(b"forged"))
            .await
            .unwrap();
        client.flush().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), error_count.recv())
            .await
            .unwrap()
            .unwrap();
    }
    let _wildcard = client.subscribe("fw.v2.>".to_owned()).await.unwrap();
    client.flush().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), error_count.recv())
        .await
        .unwrap()
        .unwrap();
    // A missing frame is terminal, before dispatching its mutation.
    let mut headers = async_nats::HeaderMap::new();
    headers.insert("Framework-Sequence", "3");
    client
        .publish_with_headers(
            a["input"].as_str().unwrap().to_owned(),
            headers,
            bytes::Bytes::from_static(b"malformed"),
        )
        .await
        .unwrap();
    let closed = tokio::time::timeout(Duration::from_secs(2), output.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        closed
            .headers
            .unwrap()
            .get("Framework-Control")
            .unwrap()
            .as_str(),
        "close"
    );
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn nats_sessions_state_isolation_and_fresh_ownership() {
    let broker = Broker::start().await;
    let token = "test-nats-native-credential-00000000000001";
    let mut runtime = runtime::Runtime::start_with_nats(
        &[],
        2,
        vec![runtime::grant(
            token,
            "native",
            &[1],
            &[Capability::Read, Capability::Write],
        )],
        json!({"heartbeat_interval":{"secs":1,"nanos":0}}),
        Some(broker.config.clone()),
    )
    .await
    .unwrap();
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let address = runtime
            .url
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap();
        let mut connection = tokio::net::TcpStream::connect(address).await.unwrap();
        connection
            .write_all(
                format!("GET /v1/ws HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut response = Vec::new();
        connection
            .take(4096)
            .read_to_end(&mut response)
            .await
            .unwrap();
        assert!(
            response.starts_with(b"HTTP/1.1 404"),
            "NATS mode must not retain the legacy session route"
        );
    }
    let (peer, _events) = Peer::connect(
        &runtime.url,
        token,
        &[Capability::Read, Capability::Write],
        PeerConfig::default(),
    )
    .await
    .unwrap();
    assert_eq!(peer.worlds(), &[1]);
    let session = peer.session_id().to_vec();
    let created = peer
        .request(
            Some(1),
            op::CREATE_ENTITY,
            &protocol::types(vec![]),
            &protocol::tuple(vec![]),
        )
        .await
        .unwrap();
    assert!(
        matches!(peer.protocol().decode_body(&protocol::primitive("u64"),&created.body).unwrap(),Value::U64(v) if v > 0)
    );
    let forbidden = peer
        .request(
            Some(2),
            op::CREATE_ENTITY,
            &protocol::types(vec![]),
            &protocol::tuple(vec![]),
        )
        .await
        .unwrap();
    assert_eq!(forbidden.kind, protocol::Kind::Error);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    peer.request(
        None,
        op::WORLDS,
        &protocol::types(vec![]),
        &protocol::tuple(vec![]),
    )
    .await
    .unwrap();
    peer.close().await;
    let (fresh, _) = Peer::connect(
        &runtime.url,
        token,
        &[Capability::Read],
        PeerConfig::default(),
    )
    .await
    .unwrap();
    assert_ne!(session, fresh.session_id());
    fresh.close().await;
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn broker_loss_ends_clients_and_stops_the_runtime_without_replay() {
    let mut broker = Broker::start().await;
    let token = "test-nats-native-credential-00000000000001";
    let mut runtime = runtime::Runtime::start_with_nats(
        &[],
        1,
        vec![runtime::grant(token, "native", &[1], &[Capability::Read])],
        json!({}),
        Some(broker.config.clone()),
    )
    .await
    .unwrap();
    let (peer, _) = Peer::connect(
        &runtime.url,
        token,
        &[Capability::Read],
        PeerConfig::default(),
    )
    .await
    .unwrap();
    broker.child.kill().unwrap();
    broker.child.wait().unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if peer
                .request(
                    None,
                    op::WORLDS,
                    &protocol::types(vec![]),
                    &protocol::tuple(vec![]),
                )
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("broker loss must end the current session");
    assert!(
        !runtime.wait_for_exit().await.unwrap().success(),
        "broker loss is an observable runtime failure"
    );
}
