//! A scripted WebSocket peer: no Framework runtime or compiler is linked here.
use framework_sdk::{
    Capability, Client, PeerConfig, Value,
    protocol::{self, Envelope, Kind, Protocol, op, primitive, tuple, types},
};
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
async fn scripted_peer_supports_canonical_reflection_and_fresh_sessions_without_replay() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/v1/ws", listener.local_addr().unwrap());
        let host = tokio::spawn(async move {
            for session in [1u8, 2] {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
                let p = Protocol::new(65536).unwrap();
                let Message::Binary(raw) = socket.next().await.unwrap().unwrap() else {
                    panic!("binary hello")
                };
                let hello = p.decode(&raw).unwrap();
                assert_eq!(hello.operation, op::HELLO);
                let mut response = Envelope {
                    version: protocol::VERSION,
                    kind: Kind::Reply,
                    id: hello.id,
                    world: None,
                    operation: op::HELLO,
                    body: p
                        .encode_body(
                            &types(vec![
                                protocol::bytes(),
                                protocol::list(primitive("u8")),
                                protocol::list(primitive("u64")),
                                primitive("u32"),
                                primitive("u16"),
                                protocol::text(),
                            ]),
                            &tuple(vec![
                                Value::Bytes(vec![session; 24]),
                                Value::List(vec![Value::U8(0), Value::U8(1)]),
                                Value::List(vec![Value::U64(1)]),
                                Value::U32(65536),
                                Value::U16(16),
                                Value::String(protocol::VALUE_PROFILE.into()),
                            ]),
                        )
                        .unwrap(),
                };
                socket
                    .send(Message::Binary(p.encode(&response).unwrap().into()))
                    .await
                    .unwrap();
                let Message::Binary(raw) = socket.next().await.unwrap().unwrap() else {
                    panic!("binary reflection")
                };
                let request = p.decode(&raw).unwrap();
                assert_eq!(request.operation, op::SCHEMAS);
                assert_eq!(request.world, Some(1));
                response.id = request.id;
                response.world = request.world;
                response.operation = op::SCHEMAS;
                response.body = p
                    .encode_body(
                        &protocol::list(types(vec![
                            protocol::text(),
                            protocol::text(),
                            protocol::bytes(),
                        ])),
                        &Value::List(vec![]),
                    )
                    .unwrap();
                socket
                    .send(Message::Binary(p.encode(&response).unwrap().into()))
                    .await
                    .unwrap();
                let Message::Binary(raw) = socket.next().await.unwrap().unwrap() else {
                    panic!("binary create")
                };
                let request = p.decode(&raw).unwrap();
                assert_eq!(request.operation, op::CREATE_ENTITY);
                response.id = request.id;
                response.operation = op::CREATE_ENTITY;
                response.body = p.encode_body(&primitive("u64"), &Value::U64(7)).unwrap();
                socket
                    .send(Message::Binary(p.encode(&response).unwrap().into()))
                    .await
                    .unwrap();
                // Closing this session cannot cause a request to be replayed into the next one.
                while let Some(Ok(message)) = socket.next().await {
                    match message {
                        Message::Close(_) => break,
                        Message::Ping(bytes) => socket.send(Message::Pong(bytes)).await.unwrap(),
                        other => panic!("unexpected request after create: {other:?}"),
                    }
                }
            }
        });
        let config = PeerConfig {
            http_transfers: false,
            ..Default::default()
        };
        let (first, _events) = Client::connect(
            &url,
            "scripted-peer-credential-000000000001",
            &[Capability::Read, Capability::Write],
            config.clone(),
        )
        .await
        .unwrap();
        let world = first.world(1).await.unwrap();
        let old = world.create_entity().await.unwrap();
        assert_eq!(old.id().to_u64(), 7);
        first.close().await;
        let (second, _events) = Client::connect(
            &url,
            "scripted-peer-credential-000000000001",
            &[Capability::Read, Capability::Write],
            config,
        )
        .await
        .unwrap();
        assert_ne!(first.session_id(), second.session_id());
        let world = second.world(1).await.unwrap();
        assert!(matches!(
            world.delete_entity(old).await,
            Err(framework_sdk::Error::Context)
        ));
        assert_eq!(world.create_entity().await.unwrap().id().to_u64(), 7);
        second.close().await;
        host.await.unwrap();
    })
    .await
    .unwrap();
}
