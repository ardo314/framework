# Schema-directed CBOR values

This document describes the runtime's internal implementation. Rust snippets refer
to private app/test code, not an importable library API. Applications use the
[SDKs](rust-sdk.md) and [standalone executable](runtime.md).

`framework-value-cbor-v1` encodes one schema-defined value as one restricted CBOR
item. The caller supplies its exact installed schema type and world context. There
is no automatic schema guessing, embedded format prefix or nominal type wrapper.
Before decoding, a transport adapter must establish the profile, exact schema identity
and matching fingerprint. The [WebSocket adapter](protocol.md) negotiates the value
profile and requires exact package fingerprints for component values. These bytes
remain application values inside a separate protocol envelope.

The codec is part of the local engine, with a borrowed schema/reference context:

```rust
use crate::{EncodingLimits, Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use std::collections::BTreeMap;

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let schemas = compile_packages(&[SchemaSource {
    name: "position.framework",
    text: "package demo:encoding@1.0.0; component position { z: u16, a: string }",
}])?;
let mut store = WorldStore::new()?;
let id = store.create_world()?;
let world = store.world_mut(id)?;
world.install_packages(&schemas)?;
let component = world.component_type("demo:encoding@1.0.0/position")?;
let value = Value::Record(BTreeMap::from([
    ("a".into(), Value::String("ok".into())),
    ("z".into(), Value::U16(7)),
]));
let codec = world.value_codec(EncodingLimits::default())?;
let encoded = codec.encode_component(&component, &value)?;
assert_eq!(encoded, [0x82, 0x07, 0x62, 0x6f, 0x6b]);
assert_eq!(codec.decode_component(&component, &encoded)?, value);
// Decoding validates and returns a value; it does not publish a component.
# Ok(())
# }
```

`encode`/`decode` accept a compiler `ValueType`, including named interface value types,
function parameter/result types and event payload types. `encode_component` and
`decode_component` use the installed component's fields. Streams have no inline value
encoding; their protocol handles belong to #15. Release borrowed world access before
transferring bytes or executing application code. Codec resource limits are independent
of world mutation limits; setting a decoded component still runs normal store validation.

## Why CBOR

Both [CBOR (RFC 8949)](https://www.rfc-editor.org/rfc/rfc8949.html) and
[MessagePack](https://github.com/msgpack/msgpack/blob/master/spec.md) support the
required integer/float, text/byte-string and array representations. Neither generic
library decoding nor serializer defaults establish schema widths or TypeScript bigint
semantics. The comparison used identical schema-directed mappings:

| Schema value | CBOR hex | MessagePack hex |
| --- | --- | --- |
| u8 128 | `1880` | `cc80` |
| u64 maximum | `1bffffffffffffffff` | `cfffffffffffffffff` |
| f32 1.0, width retained | `fa3f800000` | `ca3f800000` |
| Record/tuple `[1,"ok"]` | `8201626f6b` | `9201a26f6b` |
| Byte sequence `00ff` | `4200ff` | `c40200ff` |
| Some(None), represented `[[]]` | `8180` | `9190` |

The selected restricted CBOR profile gives a published standards reference and compact
byte-string/container headers for these examples. MessagePack can be smaller for other
values; no throughput benchmark or universal size advantage is claimed. The profile
defines its own deterministic bytes, retaining declared float width. It does **not**
claim RFC core-deterministic encoding, whose preferred float widths may be shorter.

## Exact mappings

Integers and all array/text/byte lengths use the shortest permitted CBOR header.
All multibyte numeric payloads use network byte order. The decoder rejects nonminimal
headers, indefinite lengths, tags, maps, null, undefined, unsupported simple values,
wrong numeric kinds, invalid UTF-8 and trailing bytes. It consumes exactly one item.

| Schema kind | Encoding and decoded representation |
| --- | --- |
| bool | CBOR false/true (`f4`/`f5`) |
| u8/u16/u32/u64 | CBOR unsigned integer, checked against the declared range; schema restores the exact Rust width |
| s8/s16/s32/s64 | CBOR unsigned for nonnegative values, negative integer for negatives (`-1 - argument`), checked against the signed range |
| f32 | Always binary32 (`fa` + 4 bytes); integers, binary16 and binary64 are rejected |
| f64 | Always binary64 (`fb` + 8 bytes); integers and other float widths are rejected |
| char | UTF-8 text containing exactly one Unicode scalar, excluding surrogates |
| string | UTF-8 text, without Unicode normalization |
| Record/component | Array of every field value in installed schema declaration order; exact arity, no field names or omitted defaults |
| Tuple | Array in tuple order, including an empty array for an empty tuple |
| Named record/alias/enum/etc. | Uses its definition without transmitting its nominal ID; decode restores the exact `Value::Named` wrapper from schema context |
| Enum | Zero-based index in the schema's case order |
| Flags | Array of selected zero-based case indices, strictly increasing; duplicates, descending and unknown indices are rejected |
| Variant | `[case_index]` for a unit case, `[case_index, payload]` otherwise; exact arity |
| Option | `[]` for None, `[payload]` for Some; never null |
| Result | `[0]`/`[0,payload]` for Ok; `[1]`/`[1,payload]` for Err, according to the selected arm's schema payload |
| Direct list<u8> | CBOR byte string; both `Value::Bytes` and a list of U8 encode identically; decode returns `Value::Bytes` |
| Other lists | Arrays, including lists of nominal byte aliases, whose element wrappers are restored from schema |
| entity-ref | Nonzero unsigned local entity ID, bound to the explicit decoding world |
| behaviour-ref<T> | `[entity_id, exact_concrete_type_id_text]`, with schema kind and contract validation |
| service-ref<T> | Exact concrete service type ID as text, with schema kind and contract validation |
| blob | Opaque key as a byte string, bound to the explicit decoding world; no blob storage/key format is selected |

None (`80`), Some(None) (`8180`), unit Ok (`8100`) and Ok(empty tuple) (`820080`)
remain distinct. Flags do not assume a fixed-width bitmask. Fields and case indices
depend on exact schema identity; compatible-looking schemas are not substituted.

TypeScript uses `bigint` for **all** u64 and s64 values, including small values.
Other integer widths fit a checked integral `number`. Entity IDs likewise require
lossless unsigned 64-bit handling. Never pass 64-bit payloads through `Number` or JSON
numbers. Python uses checked `int`; Rust uses the declared fixed-width scalar.

Floats preserve width, finite values, signed zero, subnormals and infinities. Encoders
normalize every NaN to positive quiet binary32 bits `7fc00000` or binary64 bits
`7ff8000000000000`; decoders reject other NaN payloads/signs. NaN payload identity and
signaling behavior do not survive encoding. Python and TypeScript must explicitly
round f32 to IEEE binary32 when writing and retain the schema width when reading.

References bind addresses without requiring their targets to exist or be available.
Decoding the same entity bytes in two different world contexts produces distinct
world-bound addresses. Encoding rejects foreign references, including nested values.
The runtime's store/world counters never appear in values. This establishes local
reference representation, not portable world IDs, cross-world references or restore
remapping; those remain #11/#19 integration work.

## Bounds and malformed input

`EncodingLimits` defaults to 16 MiB input/output, depth 64 (root zero), 1,000,000 CBOR
items, arrays of at most 100,000 elements and 1 MiB per UTF-8 string. A hard depth
ceiling of 128 bounds recursive codec traversal; larger configurations are rejected.
Named wrappers also consume depth even though they emit no CBOR wrapper. Header,
discriminant and scalar items count toward item limits. Packed bytes use the total
byte limit rather than per-byte item/array limits.

Input length is checked before decoding. Length arithmetic is checked, array counts
are checked against limits and remaining input before children are allocated, and
string bounds/UTF-8 are checked before copying. The decoder never allocates a generic
CBOR object tree first. It returns typed `EncodingError` variants for limits, schema
validation and malformed input (including a consumed byte offset). Failures never
change world state or return a partial decoded value. Inputs use validated compiler
schema objects; loading untrusted serialized schemas is a separate boundary.

These are inline-value limits, not large-value transport policy. Large typed transfer
is #16; opaque HTTP/blob bytes are not silently parsed as CBOR, and a typed `list<u8>`
is distinct from a durable blob reference. This profile does not select envelope
encoding, content negotiation, session/world addressing or persistence framing; the
WebSocket reference defines the implemented session/envelope boundary separately.

## Encoding contract tests

Runtime encoding tests and each SDK own local copies of `values.framework` and
`vectors.json`, pinning 58 examples. Each vector
names its component field (the expected schema type), a language-neutral annotated
logical value and exact encoded hex. Integer strings and float-bit strings are fixture
notation, not the wire format. The JSON definitions provide field/case order to the
independent reference checks. SDK tests resolve types from runtime reflection;
runtime tests use the compiled schema.

```sh
cargo test -p framework-runtime tests::encoding
python sdks/python/tests/fixtures/encoding/check.py
node sdks/typescript/tests/fixtures/encoding/check.ts
```

Python uses only its standard library; Node 24 runs the TypeScript check directly.
Both independently map annotated values into CBOR and structurally decode the pinned
bytes. These trusted-fixture checks are not complete SDKs or production untrusted-input
decoders. Rust tests additionally cover malformed encodings, all truncated fixtures,
limits on encode/decode, adversarial prefixes, nominal/reference scope, contract errors,
packed-byte normalization and pure decoding. CI runs both reference checks on Windows
and Linux, alongside the Rust toolchain matrix. SDK integration remains #20/#21/#22.

## Transient call values

The ordinary value/component/event profile above still rejects schema stream nodes.
`World::call_value_codec` is an explicit separate transient call boundary: a `stream<T>`
node uses a nonzero U64 handle represented dynamically as `Value::U64`. Its decoder
returns the value and introduced handle/element-schema pairs, with an independent
`with_stream_limit` guard. All non-stream value mapping and world/reference checks are
reused. The codec does not register channels or grant ownership; the invocation transport
must bind every declaration to a call, world, session and producer before accepting it.
See [streams.md](streams.md) for keys, credit, lifecycle, errors and cancellation.
Persisting an ordinary integer never persists or restores a stream resource.
