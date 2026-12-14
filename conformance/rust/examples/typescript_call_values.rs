//! Independent Rust transient-codec oracle for the installed TypeScript acceptance suite.
use framework_schema::{SchemaSource, compile_packages};
use framework_sdk::{EncodingLimits, SchemaContext, SchemaRow, ValueType, schema::from_rows};
use serde_json::{Value as Json, json};
use std::io::Read;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let packages = compile_packages(&[
        SchemaSource {
            name: "sdk.framework",
            text: include_str!("../tests/fixtures/sdk.framework"),
        },
        SchemaSource {
            name: "call-values.framework",
            text: include_str!("../../../conformance/schemas/typescript/call-values.framework"),
        },
    ])?;
    let mut world = SchemaContext::new()?;
    let rows: Vec<_> = packages
        .packages()
        .iter()
        .map(|p| SchemaRow {
            package: &p.schema().package,
            fingerprint: p.fingerprint(),
            canonical: p.canonical_bytes(),
        })
        .collect();
    world.install_packages(&from_rows(&rows)?)?;
    let mut input = Vec::new();
    std::io::stdin()
        .take(4 * 1024 * 1024 + 1)
        .read_to_end(&mut input)?;
    if input.len() > 4 * 1024 * 1024 {
        return Err("oracle input byte limit".into());
    }
    let input: Json = serde_json::from_slice(&input)?;
    let cases = input.as_array().ok_or("expected cases")?;
    if cases.len() > 256 {
        return Err("oracle case limit".into());
    }
    let mut output = Vec::new();
    for case in cases {
        let ty = value_type(case.get("type").ok_or("expected type")?, 0, &mut 32768)?;
        let hex = case
            .get("hex")
            .and_then(Json::as_str)
            .ok_or("expected hex")?;
        if hex.len() % 2 != 0 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid hex".into());
        }
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()?;
        let limit = case.get("maxStreams").and_then(Json::as_u64).unwrap_or(16);
        let codec = world
            .call_value_codec(EncodingLimits::default())?
            .with_stream_limit(usize::try_from(limit)?);
        match codec.decode(&ty, &bytes) {
            Ok(value) => {
                let encoded = codec.encode(&ty, &value.value)?;
                let streams = value
                    .streams
                    .iter()
                    .map(|stream| json!({"id":stream.id.to_string(), "element":stream.element}))
                    .collect::<Vec<_>>();
                const DIGITS: &[u8; 16] = b"0123456789abcdef";
                let mut hex = String::with_capacity(encoded.len() * 2);
                for byte in encoded {
                    hex.push(char::from(DIGITS[usize::from(byte >> 4)]));
                    hex.push(char::from(DIGITS[usize::from(byte & 15)]));
                }
                output.push(json!({"hex": hex, "streams": streams}));
            }
            Err(_) => output.push(json!({"rejected": true})),
        }
    }
    println!("{}", serde_json::to_string(&output)?);
    Ok(())
}

fn value_type(
    node: &Json,
    depth: usize,
    work: &mut usize,
) -> Result<ValueType, Box<dyn std::error::Error>> {
    if depth > 32 || *work == 0 {
        return Err("oracle schema work limit".into());
    }
    *work -= 1;
    let kind = node
        .get("kind")
        .and_then(Json::as_str)
        .ok_or("expected type kind")?;
    let value = node.get("value").ok_or("expected type value")?;
    let text = || {
        value
            .as_str()
            .map(str::to_owned)
            .ok_or("expected type identity")
    };
    Ok(match kind {
        "primitive" => ValueType::Primitive(text()?),
        "named" => ValueType::Named(text()?),
        "behaviour-ref" => ValueType::BehaviourRef(text()?),
        "service-ref" => ValueType::ServiceRef(text()?),
        "stream" => ValueType::Stream(Box::new(value_type(value, depth + 1, work)?)),
        "list" => ValueType::List(Box::new(value_type(value, depth + 1, work)?)),
        "option" => ValueType::Option(Box::new(value_type(value, depth + 1, work)?)),
        "tuple" => {
            let values = value.as_array().ok_or("expected tuple fields")?;
            if values.len() > 4096 {
                return Err("oracle tuple limit".into());
            }
            ValueType::Tuple(
                values
                    .iter()
                    .map(|value| value_type(value, depth + 1, work))
                    .collect::<Result<_, _>>()?,
            )
        }
        "result" => {
            let mut arm = |name| -> Result<_, Box<dyn std::error::Error>> {
                let value = value.get(name).ok_or("expected result arm")?;
                if value.is_null() {
                    Ok(None)
                } else {
                    Ok(Some(Box::new(value_type(value, depth + 1, work)?)))
                }
            };
            ValueType::Result {
                ok: arm("ok")?,
                error: arm("error")?,
            }
        }
        _ => return Err("unknown oracle type".into()),
    })
}
