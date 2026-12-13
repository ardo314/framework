//! Independent Rust checker for the schema also consumed by Python conformance.
use framework_runtime_core::Value;
use framework_sdk::{CallContext, Error, Result};
use std::collections::BTreeMap;
pub const CHECKER: &str = "test:python-conformance@1.0.0/checker";
pub async fn verify(context: CallContext, method: String, arguments: Value) -> Result<Value> {
    if method != "verify" {
        return Err(Error::Method(method));
    }
    let Value::Tuple(mut arguments) = arguments else {
        return Err(Error::Value);
    };
    if arguments.len() != 1 {
        return Err(Error::Value);
    }
    let asset = arguments.pop().ok_or(Error::Value)?;
    let Value::Named { type_id, value } = &asset else {
        return Err(Error::Value);
    };
    if type_id.as_ref() != "test:python-conformance@1.0.0/values/asset" {
        return Err(Error::Value);
    }
    let Value::Record(fields) = value.as_ref() else {
        return Err(Error::Value);
    };
    let Some(Value::EntityRef(entity)) = fields.get("entity") else {
        return Err(Error::Value);
    };
    let Some(content @ Value::Blob(_)) = fields.get("content") else {
        return Err(Error::Value);
    };
    let Some(edition @ Value::U64(_)) = fields.get("edition") else {
        return Err(Error::Value);
    };
    if !matches!(fields.get("payload"), Some(Value::Bytes(_))) {
        return Err(Error::Value);
    }
    let stored = context
        .world
        .get_dynamic(*entity, "test:python-conformance@1.0.0/asset-state")
        .await?;
    if stored.value
        != Some(Value::Record(BTreeMap::from([
            ("content".into(), content.clone()),
            ("edition".into(), edition.clone()),
        ])))
    {
        return Err(Error::Value);
    }
    context
        .world
        .set_dynamic(
            *entity,
            "test:python-conformance@1.0.0/verified",
            &Value::Record(BTreeMap::from([("edition".into(), edition.clone())])),
            None,
        )
        .await?;
    Ok(asset)
}
