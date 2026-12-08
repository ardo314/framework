use super::*;

async fn echo_round_trip(size: usize) {
    let max = (size + 1024 * 1024).max(4 * 1024 * 1024);
    let f = Fixture::new(ServerConfig {
        max_message_bytes: 4096,
        max_bulk_bytes: max,
        bulk_total_bytes: max * 2,
        max_call_duration: Duration::from_secs(240),
        transfer_ttl: Duration::from_secs(240),
        ..Default::default()
    })
    .await;
    let config = PeerConfig {
        max_message_bytes: 4096,
        max_bulk_bytes: max,
        request_timeout: Duration::from_secs(240),
        ..Default::default()
    };
    let (owner, mut events) = Peer::connect(&f.url, NATIVE, CAPS, config.clone())
        .await
        .unwrap();
    f.ready(&owner).await;
    let (caller, _events) = Peer::connect(&f.url, BROWSER, CAPS, config).await.unwrap();
    let mut call = f.call(&caller, false, 0);
    call.method = "echo".into();
    call.timeout = Duration::from_secs(240);
    let mut payload = vec![0x5a; size];
    payload[0] = 0x11;
    payload[size - 1] = 0xff;
    call.arguments = caller
        .protocol()
        .encode_body(&types(vec![bytes()]), &tuple(vec![Value::Bytes(payload)]))
        .unwrap();
    let started = std::time::Instant::now();
    let exercise = async {
        let wait = caller.start_invocation(1, &call).await.unwrap();
        drop(call);
        let work = timeout(Duration::from_secs(240), async {
            loop {
                if let PeerEvent::Invocation(work) = events.recv().await.unwrap() {
                    break work;
                }
            }
        })
        .await
        .unwrap();
        let args = Invocation::decode(owner.protocol(), &work.request)
            .unwrap()
            .arguments;
        let mut values = protocol::into_tuple(
            owner
                .protocol()
                .decode_body(&types(vec![bytes()]), &args)
                .unwrap(),
        )
        .unwrap();
        drop(args);
        let value = values.remove(0);
        let Value::Bytes(data) = &value else {
            panic!("expected packed bytes")
        };
        assert_eq!(data.len(), size);
        assert_eq!((data[0], data[size - 1]), (0x11, 0xff));
        assert!(data[1..size - 1].iter().all(|b| *b == 0x5a));
        let output = owner.protocol().encode_body(&bytes(), &value).unwrap();
        drop(value);
        work.respond(output).await.unwrap();
        let reply = wait.wait().await.unwrap();
        assert_eq!(reply.kind, Kind::Reply, "{reply:?}");
        let encoded = result(&caller, &reply);
        drop(reply);
        let Value::Bytes(data) = caller.protocol().decode_body(&bytes(), &encoded).unwrap() else {
            panic!("expected packed bytes")
        };
        assert_eq!(data.len(), size);
        assert_eq!((data[0], data[size - 1]), (0x11, 0xff));
        assert!(data[1..size - 1].iter().all(|b| *b == 0x5a));
    };
    tokio::pin!(exercise);
    let mut controls = 0;
    loop {
        tokio::select! {
            _ = &mut exercise => break,
            _ = tokio::time::sleep(Duration::from_millis(5)) => {
                let reply = timeout(Duration::from_secs(5), caller.request(None, op::WORLDS, &types(vec![]), &tuple(vec![]))).await.unwrap().unwrap();
                assert_eq!(reply.kind, Kind::Reply);
                controls += 1;
            }
        }
    }
    if size > 1024 {
        assert!(controls > 0);
    }
    eprintln!(
        "{size} typed bytes round trip: {:?}, {controls} concurrent controls",
        started.elapsed()
    );
    caller.close().await;
    owner.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn small_and_http_sized_typed_arguments_results_keep_control_live() {
    echo_round_trip(1024).await;
    echo_round_trip(2 * 1024 * 1024).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "explicit 1 GiB memory/workload acceptance; run in release with --ignored --nocapture"]
async fn one_gib_typed_arguments_results_keep_control_live() {
    echo_round_trip(1024 * 1024 * 1024).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancellation_during_bulk_result_preparation_keeps_owner_and_controls_alive() {
    let f = Fixture::new(ServerConfig {
        cancellation_grace: Duration::from_millis(100),
        call_poll_interval: Duration::from_millis(5),
        ..Default::default()
    })
    .await;
    let (owner, mut events) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut call = f.call(&caller, false, 0);
    call.method = "echo".into();
    call.arguments = vec![0x81, 0x40];
    let wait = caller.start_invocation(1, &call).await.unwrap();
    let work = incoming(&mut events).await;
    let output = owner
        .protocol()
        .encode_body(&bytes(), &Value::Bytes(vec![7; 8 * 1024 * 1024]))
        .unwrap();
    work.respond(output).await.unwrap();
    caller.cancel(1, wait.id).await.unwrap();
    assert_eq!(error(&caller, &wait.wait().await.unwrap()), "cancelled");
    // Exceed the cooperative cancellation grace while proving the completed handler's
    // driver acknowledges cancellation rather than leaving its owner to be evicted.
    let until = tokio::time::Instant::now() + Duration::from_millis(250);
    while tokio::time::Instant::now() < until {
        assert_eq!(
            owner
                .request(None, op::WORLDS, &types(vec![]), &tuple(vec![]))
                .await
                .unwrap()
                .kind,
            Kind::Reply
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let followup = caller
        .start_invocation(1, &f.call(&caller, false, 9))
        .await
        .unwrap();
    incoming(&mut events)
        .await
        .respond(encoded(&owner, 10))
        .await
        .unwrap();
    assert_eq!(
        result(&caller, &followup.wait().await.unwrap()),
        encoded(&caller, 10)
    );
    caller.close().await;
    owner.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bulk_arguments_still_require_the_exact_method_schema() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, mut events) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut call = f.call(&caller, false, 1);
    call.arguments = caller
        .protocol()
        .encode_body(
            &types(vec![bytes()]),
            &tuple(vec![Value::Bytes(vec![1; 2 * 1024 * 1024])]),
        )
        .unwrap();
    let reply = caller.invoke(1, &call).await.unwrap();
    assert_eq!(error(&caller, &reply), "invalid_arguments");
    assert_eq!(
        caller
            .request(None, op::WORLDS, &types(vec![]), &tuple(vec![]))
            .await
            .unwrap()
            .kind,
        Kind::Reply
    );
    let followup = caller
        .start_invocation(1, &f.call(&caller, false, 2))
        .await
        .unwrap();
    let work = incoming(&mut events).await;
    assert_eq!(
        Invocation::decode(owner.protocol(), &work.request)
            .unwrap()
            .arguments,
        encoded_tuple(&caller, 2)
    );
    work.respond(encoded(&owner, 3)).await.unwrap();
    assert_eq!(
        result(&caller, &followup.wait().await.unwrap()),
        encoded(&caller, 3)
    );
    caller.close().await;
    owner.close().await;
}

fn encoded_tuple(peer: &Peer, value: u64) -> Vec<u8> {
    peer.protocol()
        .encode_body(
            &types(vec![primitive("u64")]),
            &tuple(vec![Value::U64(value)]),
        )
        .unwrap()
}

#[tokio::test]
async fn legacy_owner_rejects_bulk_without_losing_its_session() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, mut events) = Peer::connect(
        &f.url,
        NATIVE,
        CAPS,
        PeerConfig {
            http_transfers: false,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut call = f.call(&caller, false, 0);
    call.method = "echo".into();
    call.arguments = caller
        .protocol()
        .encode_body(
            &types(vec![bytes()]),
            &tuple(vec![Value::Bytes(vec![1; 2 * 1024 * 1024])]),
        )
        .unwrap();
    assert_eq!(
        error(&caller, &caller.invoke(1, &call).await.unwrap()),
        "message_limit"
    );
    let wait = caller
        .start_invocation(1, &f.call(&caller, false, 3))
        .await
        .unwrap();
    incoming(&mut events)
        .await
        .respond(encoded(&owner, 4))
        .await
        .unwrap();
    assert_eq!(
        result(&caller, &wait.wait().await.unwrap()),
        encoded(&caller, 4)
    );
    caller.close().await;
    owner.close().await;
}

#[tokio::test]
async fn browser_transfer_preflight_uses_the_websocket_origin_allowlist() {
    let f = Fixture::new(ServerConfig {
        allowed_origins: vec!["https://inspector.test".into()],
        ..Default::default()
    })
    .await;
    let uri: hyper::Uri = f.url.parse().unwrap();
    for (origin, expected) in [
        ("https://inspector.test", 204),
        ("https://untrusted.test", 403),
    ] {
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
        let response = client
            .send_request(
                hyper::Request::builder()
                    .method("OPTIONS")
                    .uri("/v1/transfers/000000000000000000000000000000000000000000000000")
                    .header("host", uri.authority().unwrap().as_str())
                    .header("origin", origin)
                    .header("access-control-request-method", "PUT")
                    .header(
                        "access-control-request-headers",
                        "x-framework-session, x-framework-sha256",
                    )
                    .body(http_body_util::Full::new(::bytes::Bytes::new()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), expected);
        if expected == 204 {
            assert_eq!(response.headers()["access-control-allow-origin"], origin);
            assert!(
                response.headers()["access-control-allow-headers"]
                    .to_str()
                    .unwrap()
                    .contains("x-framework-session")
            );
            assert!(
                response.headers()["access-control-expose-headers"]
                    .to_str()
                    .unwrap()
                    .contains("x-framework-sha256")
            );
        } else {
            assert!(
                !response
                    .headers()
                    .contains_key("access-control-allow-origin")
            );
        }
        connection.abort();
    }
}
