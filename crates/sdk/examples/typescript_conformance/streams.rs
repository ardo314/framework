//! Independent Rust owners for JavaScript live caller conformance.
use framework_runtime_core::Value;
use framework_sdk::{CallContext, Error, Result};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

pub const WORKER: &str = "test:typescript-streams@1.0.0/worker";
pub async fn verify_node(world: framework_sdk::RemoteWorld) -> Result<()> {
    for (method, expected) in [("duplex", 552u64), ("nested", 576), ("self", 576)] {
        let mut call = world
            .callable("test:typescript-streams@1.0.0/node-worker", None)?
            .start(
                method,
                Value::Tuple(vec![Value::U64(1)]),
                std::time::Duration::from_secs(10),
            )
            .await?;
        let scope = call.streams().await?.ok_or(Error::Value)?;
        if call.wait().await?.value != Value::U64(1) {
            return Err(Error::Value);
        }
        let mut sender = scope.sender(1).await.map_err(|_| Error::Value)?;
        let mut receiver = scope.receiver(1).await.map_err(|_| Error::Value)?;
        let producer_world = world.clone();
        let producing = tokio::spawn(async move {
            for value in 0u64..24 {
                sender
                    .send(producer_world.encode_value(&value)?)
                    .await
                    .map_err(|_| Error::Value)?;
            }
            sender.close().await.map_err(|_| Error::Value)
        });
        let mut total = 0u64;
        while let Some(bytes) = receiver.recv().await.map_err(|_| Error::Value)? {
            total = total
                .checked_add(world.decode_value::<u64>(&bytes)?)
                .ok_or(Error::Value)?;
        }
        producing.await.map_err(|_| Error::Value)??;
        if total != expected || scope.ended().await != "completed" {
            return Err(Error::Value);
        }
    }
    Ok(())
}
pub async fn handle(
    context: CallContext,
    method: String,
    arguments: Value,
    progress: Arc<AtomicU64>,
) -> Result<Value> {
    if method == "progress" {
        return Ok(Value::U64(progress.load(Ordering::SeqCst)));
    }
    let scope = context.streams.ok_or(Error::Value)?;
    let Value::Tuple(arguments) = arguments else {
        return Err(Error::Value);
    };
    let world = context.world;
    if method == "empty" {
        return Ok(Value::Option(None));
    }
    if method == "input" || method == "nested-input" {
        let [Value::U64(id)] = arguments.as_slice() else {
            return Err(Error::Value);
        };
        let mut receiver = scope.receiver(*id).await.map_err(|_| Error::Value)?;
        let mut total = 0u64;
        while let Some(bytes) = receiver.recv().await.map_err(|_| Error::Value)? {
            let value = world.decode_value::<u64>(&bytes)?;
            if method == "nested-input" {
                let mut nested = scope.receiver(value).await.map_err(|_| Error::Value)?;
                while let Some(bytes) = nested.recv().await.map_err(|_| Error::Value)? {
                    total = total
                        .checked_add(world.decode_value::<u64>(&bytes)?)
                        .ok_or(Error::Value)?;
                }
            } else {
                total = total.checked_add(value).ok_or(Error::Value)?;
            }
        }
        return Ok(Value::U64(total));
    }
    progress.store(0, Ordering::SeqCst);
    // Returning the handle precedes StreamOpen for callee-produced channels. The task
    // takes its sender afterwards and retains the original invocation's ownership.
    tokio::spawn(async move {
        let run = async {
            let mut sender = scope.sender(1).await.map_err(|_| Error::Value)?;
            match method.as_str() {
                "output" | "failure" => {
                    let count = if method == "failure" { 1 } else { 32 };
                    for value in 0..count {
                        sender
                            .send(world.encode_value(&if method == "failure" {
                                42u64
                            } else {
                                value
                            })?)
                            .await
                            .map_err(|_| Error::Value)?;
                        progress.fetch_add(1, Ordering::SeqCst);
                    }
                    if method == "failure" {
                        sender
                            .fail("fixture_failed".into())
                            .await
                            .map_err(|_| Error::Value)?;
                    } else {
                        sender.close().await.map_err(|_| Error::Value)?;
                    }
                }
                "duplex" | "relay" => {
                    let [Value::U64(id)] = arguments.as_slice() else {
                        return Err(Error::Value);
                    };
                    let mut receiver = scope.receiver(*id).await.map_err(|_| Error::Value)?;
                    while let Some(bytes) = receiver.recv().await.map_err(|_| Error::Value)? {
                        let bytes = if method == "relay" {
                            bytes
                        } else {
                            world.encode_value(
                                &world
                                    .decode_value::<u64>(&bytes)?
                                    .checked_mul(2)
                                    .ok_or(Error::Value)?,
                            )?
                        };
                        sender.send(bytes).await.map_err(|_| Error::Value)?;
                    }
                    sender.close().await.map_err(|_| Error::Value)?;
                }
                "nested-output" => {
                    sender
                        .send(world.encode_value(&2u64)?)
                        .await
                        .map_err(|_| Error::Value)?;
                    sender.close().await.map_err(|_| Error::Value)?;
                    let mut nested = scope.sender(2).await.map_err(|_| Error::Value)?;
                    nested
                        .send(world.encode_value(&99u64)?)
                        .await
                        .map_err(|_| Error::Value)?;
                    nested.close().await.map_err(|_| Error::Value)?;
                }
                _ => return Err(Error::Value),
            }
            Ok::<_, Error>(())
        };
        // Cancellation/stop/deadline are expected acceptance paths. Dropping any
        // unfinished Rust endpoint signals its invocation; no retry is attempted.
        let _ = run.await;
    });
    Ok(Value::U64(1))
}
