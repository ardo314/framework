use super::*;

fn invocation(f: &Fixture, method: &str, arguments: Vec<u8>) -> Invocation {
    Invocation {
        target: 0,
        entity: Some(f.entity),
        concrete: DEVICE.into(),
        fingerprint: f.fingerprint.clone(),
        method: method.into(),
        arguments,
        timeout: Duration::from_secs(3),
    }
}
#[tokio::test]
async fn client_stream_waits_for_credit_and_delivers_typed_items_before_completion() {
    let f = Fixture::new(ServerConfig {
        stream_window: 2,
        ..Default::default()
    })
    .await;
    let (owner, mut dispatches) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut request = caller
        .start_invocation(1, &invocation(&f, "input-stream", vec![0x81, 1]))
        .await
        .unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    let mut sender = scope.sender(1).await.unwrap();
    let mut receiver = remote.receiver(1).await.unwrap();
    sender.send(encoded(&caller, 4)).await.unwrap();
    sender.send(encoded(&caller, 5)).await.unwrap();
    {
        let blocked = sender.send(encoded(&caller, 6));
        tokio::pin!(blocked);
        // Both credits have been spent; a simultaneous normal control request must still complete.
        tokio::select! { biased; result = &mut blocked => panic!("sent without credit: {result:?}"), _ = request_control(&caller) => {} }
        assert_eq!(receiver.recv().await.unwrap(), Some(encoded(&caller, 4)));
        blocked.as_mut().await.unwrap();
    }
    assert_eq!(receiver.recv().await.unwrap(), Some(encoded(&caller, 5)));
    assert_eq!(receiver.recv().await.unwrap(), Some(encoded(&caller, 6)));
    sender.close().await.unwrap();
    assert_eq!(receiver.recv().await.unwrap(), None);
    call.respond(encoded(&owner, 15)).await.unwrap();
    assert_eq!(
        result(&caller, &request.wait().await.unwrap()),
        encoded(&caller, 15)
    );
}
async fn request_control(peer: &Peer) {
    let reply = peer
        .request(None, op::WORLDS, &types(vec![]), &tuple(vec![]))
        .await
        .unwrap();
    assert_eq!(reply.kind, Kind::Reply);
}

#[tokio::test]
async fn server_stream_outlives_result_and_duplex_channels_make_independent_progress() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, mut dispatches) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut service = invocation(&f, "duplex-stream", vec![0x81, 1]);
    service.target = 1;
    service.entity = None;
    service.concrete = SERVICE.into();
    let mut request = caller.start_invocation(1, &service).await.unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    call.respond(vec![1]).await.unwrap();
    assert_eq!(result(&caller, &request.wait().await.unwrap()), vec![1]);
    let mut input = scope.sender(1).await.unwrap();
    let mut input_reader = remote.receiver(1).await.unwrap();
    let mut output = remote.sender(1).await.unwrap();
    let mut output_reader = scope.receiver(1).await.unwrap();
    for value in 1..=4 {
        tokio::try_join!(
            input.send(encoded(&caller, value)),
            output.send(encoded(&owner, value + 10))
        )
        .unwrap();
        assert_eq!(
            input_reader.recv().await.unwrap(),
            Some(encoded(&owner, value))
        );
        assert_eq!(
            output_reader.recv().await.unwrap(),
            Some(encoded(&caller, value + 10))
        );
    }
    input.close().await.unwrap();
    output.close().await.unwrap();
    assert!(input_reader.recv().await.unwrap().is_none());
    assert!(output_reader.recv().await.unwrap().is_none());
}

#[tokio::test]
async fn nested_handles_and_multiple_typed_channels_are_scoped_and_parent_eof_preserves_children() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, mut dispatches) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut request = caller
        .start_invocation(1, &invocation(&f, "nested-stream", vec![0x81, 1]))
        .await
        .unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    let mut parent = scope.sender(1).await.unwrap();
    let mut parent_reader = remote.receiver(1).await.unwrap();
    parent.send(vec![2]).await.unwrap();
    assert_eq!(parent_reader.recv().await.unwrap(), Some(vec![2]));
    parent.close().await.unwrap();
    assert!(parent_reader.recv().await.unwrap().is_none());
    let mut child = scope.sender(2).await.unwrap();
    let mut child_reader = remote.receiver(2).await.unwrap();
    child.send(encoded(&caller, 42)).await.unwrap();
    assert_eq!(
        child_reader.recv().await.unwrap(),
        Some(encoded(&caller, 42))
    );
    child.close().await.unwrap();
    assert!(child_reader.recv().await.unwrap().is_none());
    call.respond(encoded(&owner, 42)).await.unwrap();
    assert_eq!(
        result(&caller, &request.wait().await.unwrap()),
        encoded(&caller, 42)
    );

    let mut request = caller
        .start_invocation(1, &invocation(&f, "multiple-streams", vec![0x82, 1, 2]))
        .await
        .unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    call.respond(vec![0x82, 1, 2]).await.unwrap();
    request.wait().await.unwrap();
    let mut a = scope.sender(1).await.unwrap();
    let mut b = scope.sender(2).await.unwrap();
    let mut ar = remote.receiver(1).await.unwrap();
    let mut br = remote.receiver(2).await.unwrap();
    let mut x = remote.sender(1).await.unwrap();
    let mut y = remote.sender(2).await.unwrap();
    let mut xr = scope.receiver(1).await.unwrap();
    let mut yr = scope.receiver(2).await.unwrap();
    let text_bytes = caller
        .protocol()
        .encode_body(&text(), &Value::String("typed".into()))
        .unwrap();
    tokio::try_join!(
        a.send(vec![7]),
        b.send(text_bytes.clone()),
        x.send(vec![8]),
        y.send(text_bytes.clone())
    )
    .unwrap();
    assert_eq!(ar.recv().await.unwrap(), Some(vec![7]));
    assert_eq!(br.recv().await.unwrap(), Some(text_bytes.clone()));
    assert_eq!(xr.recv().await.unwrap(), Some(vec![8]));
    assert_eq!(yr.recv().await.unwrap(), Some(text_bytes));
    tokio::try_join!(a.close(), b.close(), x.close(), y.close()).unwrap();
    assert!(ar.recv().await.unwrap().is_none());
    assert!(br.recv().await.unwrap().is_none());
    assert!(xr.recv().await.unwrap().is_none());
    assert!(yr.recv().await.unwrap().is_none());
}

#[tokio::test]
async fn cancellation_of_a_blocked_stream_withdraws_the_invocation_and_reclaims_admission() {
    let f = Fixture::new(ServerConfig {
        stream_window: 1,
        max_calls: 1,
        calls_per_caller: 1,
        calls_per_callee: 1,
        ..Default::default()
    })
    .await;
    let (owner, mut dispatches) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut request = caller
        .start_invocation(1, &invocation(&f, "input-stream", vec![0x81, 1]))
        .await
        .unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    let receiver = remote.receiver(1).await.unwrap();
    let mut sender = scope.sender(1).await.unwrap();
    sender.send(vec![1]).await.unwrap();
    let mut cancellation = call.cancellation();
    let blocked = async { sender.send(vec![2]).await };
    let cancel = async {
        receiver.cancel().await.unwrap();
    };
    let (blocked, ()) = tokio::join!(blocked, cancel);
    assert!(blocked.is_err());
    assert_eq!(cancellation.cancelled().await, "stream_cancelled");
    assert_eq!(
        error(&caller, &request.wait().await.unwrap()),
        "stream_cancelled"
    );
    call.fail("cancelled".to_owned()).await.unwrap();
    request_control(&owner).await; // Fences the cancellation acknowledgement on the server.
    let next = caller
        .start_invocation(1, &f.call(&caller, false, 9))
        .await
        .unwrap();
    incoming(&mut dispatches)
        .await
        .respond(vec![9])
        .await
        .unwrap();
    assert_eq!(result(&caller, &next.wait().await.unwrap()), vec![9]);
}

#[tokio::test]
async fn pause_preserves_admitted_streams_and_stop_aborts_streams_after_the_method_result() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, mut dispatches) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut request = caller
        .start_invocation(1, &invocation(&f, "streaming", vec![0x80]))
        .await
        .unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    call.respond(vec![1]).await.unwrap();
    request.wait().await.unwrap();
    let mut writer = remote.sender(1).await.unwrap();
    let mut reader = scope.receiver(1).await.unwrap();
    lifecycle(&owner, 2).await;
    writer.send(vec![7]).await.unwrap();
    assert_eq!(reader.recv().await.unwrap(), Some(vec![7]));
    assert_eq!(
        error(
            &caller,
            &caller.invoke(1, &f.call(&caller, false, 1)).await.unwrap()
        ),
        "world_inactive"
    );
    lifecycle(&owner, 3).await;
    assert_eq!(
        timeout(Duration::from_secs(2), scope.ended())
            .await
            .unwrap(),
        "world_stopped"
    );
    assert!(writer.send(vec![8]).await.is_err());
    assert!(reader.recv().await.is_err());
    request_control(&owner).await;
}

#[tokio::test]
async fn deadline_and_disconnect_abort_returned_streams_without_replay() {
    let f = Fixture::new(ServerConfig::default()).await;
    let (owner, mut dispatches) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut call_spec = invocation(&f, "streaming", vec![0x80]);
    call_spec.timeout = Duration::from_millis(500);
    let mut request = caller.start_invocation(1, &call_spec).await.unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    call.respond(vec![1]).await.unwrap();
    request.wait().await.unwrap();
    let mut reader = scope.receiver(1).await.unwrap();
    let _writer = remote.sender(1).await.unwrap();
    assert_eq!(
        timeout(Duration::from_secs(2), scope.ended())
            .await
            .unwrap(),
        "deadline_exceeded"
    );
    assert!(reader.recv().await.is_err());
    request_control(&owner).await;
    let mut request = caller
        .start_invocation(1, &invocation(&f, "streaming", vec![0x80]))
        .await
        .unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    call.respond(vec![1]).await.unwrap();
    request.wait().await.unwrap();
    let mut reader = scope.receiver(1).await.unwrap();
    owner.close().await;
    assert_eq!(
        timeout(Duration::from_secs(2), scope.ended())
            .await
            .unwrap(),
        "call_ended"
    );
    assert!(reader.recv().await.is_err());
}

#[tokio::test]
async fn typed_stream_frames_enforce_owner_world_sequence_credit_and_payload_boundaries() {
    let f = Fixture::new(ServerConfig {
        stream_window: 1,
        ..Default::default()
    })
    .await;
    let (owner, mut dispatches) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut request = caller
        .start_invocation(1, &invocation(&f, "input-stream", vec![0x81, 1]))
        .await
        .unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    let _receiver = remote.receiver(1).await.unwrap();
    let key = tuple(vec![Value::U64(scope.call()), Value::U8(0), Value::U64(1)]);
    let (stranger, _events) = f.peer(NATIVE).await;
    let data = tuple(vec![key.clone(), Value::U64(1), Value::Bytes(vec![1])]);
    let reply = stranger
        .request(
            Some(1),
            op::STREAM_ITEM,
            &protocol::stream_item_type(),
            &data,
        )
        .await
        .unwrap();
    assert_eq!(error(&stranger, &reply), "stream_not_owned");
    let reply = owner
        .request(
            Some(2),
            op::STREAM_CREDIT,
            &protocol::stream_credit_type(),
            &tuple(vec![key.clone(), Value::U64(1)]),
        )
        .await
        .unwrap();
    assert_eq!(error(&owner, &reply), "world_context");
    let reply = owner
        .request(
            Some(1),
            op::STREAM_CREDIT,
            &protocol::stream_credit_type(),
            &tuple(vec![key.clone(), Value::U64(2)]),
        )
        .await
        .unwrap();
    assert_eq!(error(&owner, &reply), "stream_credit");
    let bad = tuple(vec![key.clone(), Value::U64(0), Value::Bytes(vec![1])]);
    let reply = caller
        .request(
            Some(1),
            op::STREAM_ITEM,
            &protocol::stream_item_type(),
            &bad,
        )
        .await
        .unwrap();
    assert_eq!(error(&caller, &reply), "stream_order");
    let mut sender = scope.sender(1).await.unwrap();
    assert!(sender.send(vec![0xf5]).await.is_err());
    drop(sender);
    assert_eq!(
        error(&caller, &request.wait().await.unwrap()),
        "stream_cancelled"
    );
    call.fail("cancelled").await.unwrap();
    let bad = caller
        .invoke(1, &invocation(&f, "multiple-streams", vec![0x82, 1, 1]))
        .await
        .unwrap();
    assert_eq!(error(&caller, &bad), "stream_handle");
}

#[tokio::test]
async fn tiny_queues_keep_control_and_other_channels_moving_while_one_receiver_stalls() {
    let f = Fixture::new(ServerConfig {
        output_queue: 2,
        stream_window: 1,
        ..Default::default()
    })
    .await;
    let config = PeerConfig {
        write_queue: 2,
        stream_window: 1,
        ..Default::default()
    };
    let (owner, mut dispatches) = Peer::connect(&f.url, NATIVE, CAPS, config.clone())
        .await
        .unwrap();
    f.ready(&owner).await;
    let (caller, _events) = Peer::connect(&f.url, BROWSER, CAPS, config).await.unwrap();
    let mut spec = invocation(&f, "multiple-streams", vec![0x82, 1, 2]);
    spec.timeout = Duration::from_secs(10);
    let mut request = caller.start_invocation(1, &spec).await.unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    call.respond(vec![0x82, 1, 2]).await.unwrap();
    request.wait().await.unwrap();
    let mut a = scope.sender(1).await.unwrap();
    let mut b = scope.sender(2).await.unwrap();
    let mut ar = remote.receiver(1).await.unwrap();
    let mut br = remote.receiver(2).await.unwrap();
    let mut x = remote.sender(1).await.unwrap();
    let mut y = remote.sender(2).await.unwrap();
    let mut xr = scope.receiver(1).await.unwrap();
    let mut yr = scope.receiver(2).await.unwrap();
    a.send(vec![1]).await.unwrap();
    {
        let blocked = a.send(vec![2]);
        tokio::pin!(blocked);
        let progress = async {
            for value in 3..=10 {
                timeout(Duration::from_secs(2), request_control(&caller))
                    .await
                    .unwrap();
                let text_bytes = caller
                    .protocol()
                    .encode_body(&text(), &Value::String(value.to_string()))
                    .unwrap();
                tokio::try_join!(
                    b.send(text_bytes.clone()),
                    x.send(vec![value]),
                    y.send(text_bytes.clone())
                )
                .unwrap();
                assert_eq!(br.recv().await.unwrap(), Some(text_bytes.clone()));
                assert_eq!(xr.recv().await.unwrap(), Some(vec![value]));
                assert_eq!(yr.recv().await.unwrap(), Some(text_bytes));
            }
        };
        tokio::select! { biased; result = &mut blocked => panic!("stalled stream sent: {result:?}"), _ = progress => {} }
        assert_eq!(ar.recv().await.unwrap(), Some(vec![1]));
        blocked.await.unwrap();
    }
    assert_eq!(ar.recv().await.unwrap(), Some(vec![2]));
    tokio::try_join!(a.close(), b.close(), x.close(), y.close()).unwrap();
    assert!(ar.recv().await.unwrap().is_none());
    assert!(br.recv().await.unwrap().is_none());
    assert!(xr.recv().await.unwrap().is_none());
    assert!(yr.recv().await.unwrap().is_none());
    assert_eq!(
        timeout(Duration::from_secs(2), scope.ended())
            .await
            .unwrap(),
        "completed"
    );
}

#[tokio::test]
async fn self_invoked_streams_deliver_failure_after_items_and_release_the_call() {
    let f = Fixture::new(ServerConfig {
        stream_window: 1,
        ..Default::default()
    })
    .await;
    let (peer, mut dispatches) = f.peer(NATIVE).await;
    f.ready(&peer).await;
    let mut request = peer
        .start_invocation(1, &invocation(&f, "streaming", vec![0x80]))
        .await
        .unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    call.respond(vec![1]).await.unwrap();
    request.wait().await.unwrap();
    let mut writer = remote.sender(1).await.unwrap();
    let mut reader = scope.receiver(1).await.unwrap();
    writer.send(vec![7]).await.unwrap();
    writer.fail("source failed".into()).await.unwrap();
    assert_eq!(reader.recv().await.unwrap(), Some(vec![7]));
    assert!(
        matches!(reader.recv().await, Err(framework_runtime_core::network::StreamError::Ended(reason)) if reason == "source failed")
    );
    assert!(reader.recv().await.unwrap().is_none());
    assert_eq!(
        timeout(Duration::from_secs(2), scope.ended())
            .await
            .unwrap(),
        "completed"
    );
    request_control(&peer).await;
}

#[tokio::test]
async fn global_stream_admission_is_reclaimed_after_eof_and_oversized_items_fail_without_delivery()
{
    let f = Fixture::new(ServerConfig {
        max_streams: 1,
        streams_per_call: 1,
        max_stream_item_bytes: 8,
        ..Default::default()
    })
    .await;
    let (owner, mut dispatches) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut request = caller
        .start_invocation(1, &invocation(&f, "streaming", vec![0x80]))
        .await
        .unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    call.respond(vec![1]).await.unwrap();
    request.wait().await.unwrap();
    let mut writer = remote.sender(1).await.unwrap();
    let mut reader = scope.receiver(1).await.unwrap();
    let rejected = caller
        .invoke(1, &invocation(&f, "input-stream", vec![0x81, 2]))
        .await
        .unwrap();
    assert_eq!(error(&caller, &rejected), "stream_limit");
    assert!(matches!(
        writer.send(vec![0; 9]).await,
        Err(framework_runtime_core::network::StreamError::Limit)
    ));
    writer.send(vec![7]).await.unwrap();
    writer.close().await.unwrap();
    assert_eq!(reader.recv().await.unwrap(), Some(vec![7]));
    assert!(reader.recv().await.unwrap().is_none());
    assert_eq!(
        timeout(Duration::from_secs(2), scope.ended())
            .await
            .unwrap(),
        "completed"
    );
    let mut request = caller
        .start_invocation(1, &invocation(&f, "input-stream", vec![0x81, 2]))
        .await
        .unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    let writer = scope.sender(2).await.unwrap();
    let mut reader = remote.receiver(2).await.unwrap();
    writer.close().await.unwrap();
    assert!(reader.recv().await.unwrap().is_none());
    call.respond(vec![0]).await.unwrap();
    assert_eq!(result(&caller, &request.wait().await.unwrap()), vec![0]);
}

#[tokio::test]
async fn caller_disconnect_aborts_owner_channels_and_reconnect_cannot_resume_old_handles() {
    let f = Fixture::new(ServerConfig {
        max_calls: 1,
        calls_per_caller: 1,
        calls_per_callee: 1,
        ..Default::default()
    })
    .await;
    let (owner, mut dispatches) = f.peer(NATIVE).await;
    f.ready(&owner).await;
    let (caller, _events) = f.peer(BROWSER).await;
    let mut request = caller
        .start_invocation(1, &invocation(&f, "streaming", vec![0x80]))
        .await
        .unwrap();
    let scope = request.streams().await.unwrap();
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    call.respond(vec![1]).await.unwrap();
    request.wait().await.unwrap();
    let mut writer = remote.sender(1).await.unwrap();
    let _reader = scope.receiver(1).await.unwrap();
    caller.close().await;
    assert_eq!(
        timeout(Duration::from_secs(2), remote.ended())
            .await
            .unwrap(),
        "caller_disconnected"
    );
    assert!(writer.send(vec![7]).await.is_err());
    request_control(&owner).await;
    let (fresh, _events) = f.peer(BROWSER).await;
    let old_key = tuple(vec![Value::U64(scope.call()), Value::U8(1), Value::U64(1)]);
    let rejected = fresh
        .request(
            Some(1),
            op::STREAM_CREDIT,
            &protocol::stream_credit_type(),
            &tuple(vec![old_key, Value::U64(1)]),
        )
        .await
        .unwrap();
    assert_eq!(error(&fresh, &rejected), "stream_ended");
    let mut request = fresh
        .start_invocation(1, &invocation(&f, "streaming", vec![0x80]))
        .await
        .unwrap();
    let new_scope = request.streams().await.unwrap();
    assert_ne!(scope.call(), new_scope.call());
    let call = incoming(&mut dispatches).await;
    let remote = call.stream_scope.clone().unwrap();
    call.respond(vec![1]).await.unwrap();
    request.wait().await.unwrap();
    remote.sender(1).await.unwrap().close().await.unwrap();
    assert!(
        new_scope
            .receiver(1)
            .await
            .unwrap()
            .recv()
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        timeout(Duration::from_secs(2), new_scope.ended())
            .await
            .unwrap(),
        "completed"
    );
}
