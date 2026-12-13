use framework_runtime_core::Value;
use framework_sdk::{CallContext, RemoteWorld};
use std::time::Duration;

pub const RUST: &str = "test:typescript-transfers@1.0.0/rust-worker";
const NODE: &str = "test:typescript-transfers@1.0.0/node-worker";

pub async fn handle(
    mut context: CallContext,
    method: String,
    arguments: Value,
) -> framework_sdk::Result<Value> {
    let Value::Tuple(values) = arguments else {
        return Err(framework_sdk::Error::Value);
    };
    match method.as_str() {
        "echo" | "nominal" => values.into_iter().next().ok_or(framework_sdk::Error::Value),
        "large" => Ok(Value::Bytes(payload())),
        "relay" => Ok(context
            .world
            .callable(NODE, None)?
            .call("echo", Value::Tuple(values), Duration::from_secs(10))
            .await?
            .value),
        "wait" => {
            context.cancellation.cancelled().await;
            Err(framework_sdk::Error::Value)
        }
        _ => Err(framework_sdk::Error::Value),
    }
}
fn payload() -> Vec<u8> {
    (0u8..251).cycle().take(2 * 1024 * 1024).collect()
}
pub async fn verify_node(world: RemoteWorld) -> framework_sdk::Result<()> {
    for method in ["echo", "relay"] {
        let expected = Value::Bytes(payload());
        let result = world
            .callable(NODE, None)?
            .call(
                method,
                Value::Tuple(vec![expected.clone()]),
                Duration::from_secs(10),
            )
            .await?;
        if result.value != expected {
            return Err(framework_sdk::Error::Value);
        }
    }
    Ok(())
}
