# Native Rust SDK

`framework-sdk` connects native Rust applications to the authoritative runtime.
The package in `sdks/rust` owns its client metadata, values, scoped handles, codec
and native protocol implementation. It has no dependency on the Rust core, server
transport or IDL compiler. A runtime in any language can implement the same contract.
The sibling Python and TypeScript SDKs follow this boundary too.
Add this directory as a path dependency; it is not published to crates.io.
Use a Tokio runtime with networking enabled.

```rust,no_run
use framework_sdk::{Capability, Client, Diagnostic, PeerConfig, Result};

#[tokio::main]
async fn main() -> Result<()> {
    let token = std::env::var("FRAMEWORK_TOKEN").expect("host credential");
    let (client, mut diagnostics) = Client::connect(
        "http://127.0.0.1:7760/v2/sessions", &token,
        &[Capability::Read, Capability::Write], PeerConfig::default(),
    ).await?;
    let monitor = tokio::spawn(async move {
        while let Some(event) = diagnostics.recv().await {
            match event {
                Diagnostic::Notification(notification) => {
                    // Route lifecycle, query and event notifications to their consumers.
                    println!("operation {}", notification.frame.operation);
                }
                Diagnostic::HandlerFailed { error, .. } => eprintln!("{error}"),
                Diagnostic::Disconnected => break,
            }
        }
    });
    let world = client.world(client.worlds()[0]).await?;
    let entity = world.create_entity().await?;
    world.delete_entity(entity).await?;
    client.close().await;
    monitor.await.expect("diagnostic task");
    Ok(())
}
```

Keep the `Client` alive while using its worlds and drain diagnostics continuously.
The diagnostic queue is bounded by `PeerConfig::event_queue`. A full or dropped
receiver closes the session; notification loss cannot leave the application quietly
using stale state. Queued notifications may remain after closure. `is_closed()` and
handle operations report closure even when no final diagnostic fits in the queue.

## Reflection and dynamic operations

`Client::world(handle)` fetches canonical reflection through operation 2 and checks
canonical bytes, package identities, exact dependency fingerprints and metadata
before exposing it. No IDL is parsed or compiled in the client. `reflection()` returns
detached metadata packages; `refresh()` explicitly loads later installations.
Reflection requires Read permission and fits within the negotiated inline frame
limit; excessive responses return `result_limit`. Canonical metadata is larger than
IDL source, so configure an appropriate frame limit for the installed package set.

`RemoteWorld` provides entity creation/deletion, dynamic and typed component reads,
writes, conditional writes, finite queries, query subscriptions, concrete callable
addresses, attachment, service declaration, lifecycle control and registration.
`get_dynamic`, `set_dynamic`, `encode_dynamic` and `decode_dynamic` use `Value` and
explicit nominal schema IDs. `query` accepts structural `Query` selectors and returns
world-bound rows. `request_raw` exposes other existing protocol operations with
explicit body types; its caller is responsible for operation-specific semantics.

Queries materialize one bounded response. There is no wire cursor, retained query
snapshot or mutation batch API. Each component mutation is one runtime operation;
multiple awaited writes can leave earlier successes applied. Server limits and
capabilities remain authoritative.

`world.entity(local_id)` constructs a scoped address without checking existence.
Entity, revision, subscription and decoded reference handles belong to one local
world context in one connection. Passing them to a new connection fails locally.
Notifications retain their originating session and are similarly fenced.

## Generated clients and stateless implementations

Generate SDK adapters with the same exact package/dependency inputs as `link`:

```sh
cargo run -p framework-schema -- generate-rust-sdk examples/schemas/sensors --output bindings.rs
```

Include the output in a module in a crate depending on `framework-sdk`. This mode
adds `SdkValue` conversions, typed component markers, callable `Client` adapters,
static registration dispatch and `SCHEMA_ROWS`. The original `generate-rust`
continues emitting dependency-free host contracts. SDK modules share
`framework_sdk::binding` and specialize resource types to `SdkHost`.

For a generated `counter::Value`, use `world.set(entity, &value)`,
`world.get::<counter::Value>(entity)` and `compare_set` with the returned revision.
`query_components::<counter::Value>(filter)` returns typed optional component rows.
Named values and component types verify package fingerprints before conversion.
Conversions preserve exact widths, nonfinite floats, nominal aliases and typed
references; `Vec<u8>` remains bytes. SDK `TupleUnit` represents explicit `tuple<>`,
including a present empty result payload; `()` represents an absent result arm.
Native tuple conversions support up to twelve fields; use dynamic `Value` for wider
tuples. Stream IDs are transient and cannot be stored with the ordinary value codec.

A generated behaviour/service `Client::new(world.callable(concrete, entity)?)`
validates its expected interface ancestry and preserves the concrete destination.
Service destinations use `None` for the entity. An async generated method returns
`TypedCall<T>`; call `wait().await` for `CallOutput<T>`. The outer SDK result denotes
framework failure; a declared domain `Result` remains inside `CallOutput::value`.
Use `cancel().await` to request cancellation. Finite large arguments/results use
the peer's negotiated HTTP transfer path automatically.

Implement generated `Calls<SdkHost, CallContext>` traits using static async methods
and implement the concrete `Implementation<SdkHost>` marker. Then retain the token
returned by `concrete::register::<Implementation>(&world).await`. Each call receives
its world, optional entity, concrete type, method, invocation ID, cancellation and
optional stream scope. Contexts do not contain persistent per-entity objects.
Handlers may await nested outgoing calls: the independent peer reader continues
processing responses, control traffic and incoming dispatch.

Native implementation futures must be `Send`; the implementation is `Send + Sync`.
Concurrent handler tasks are bounded by `PeerConfig::max_incoming`. Application code
must yield and observe `context.cancellation`; blocking work belongs on an appropriate
worker. Cancellation is cooperative. `TypedCall::streams()` exposes admission before
the final result, permitting credit-driven input production; result stream scopes
remain in `CallOutput::streams`. Encode/decode stream elements with world value
methods and use the transport scope's sender/receiver APIs.

`Callable::subscribe::<Marker>()` and `publish::<Marker>()` preserve
generated payload types. Feed matching diagnostic notifications into the returned
event subscription's `decode`; sequence gaps and terminal notifications are errors.
Query notifications can be decoded with `RemoteWorld::decode_notification` and the
protocol's query change shape. Follow [subscription](https://github.com/ardo314/framework/blob/main/docs/subscriptions.md) and
[event](https://github.com/ardo314/framework/blob/main/docs/events.md) rules for explicit resync and live-only gaps.

## Permissions, lifecycle and reconnect

Invoke-only or Execute-only connections can use
`client.world_with_schemas(handle, generated::SCHEMA_ROWS)` without Read.
Local contract loading does not authorize access. Invocation checks the concrete runtime
fingerprint; SDK registration uses checked operation 34 before creating ownership.
Old servers that lack these operations return explicit protocol errors; there is no
unchecked registration fallback. Execute-only plugins learn lifecycle state from
registration replies and lifecycle notifications. After observing the current start
generation, call `world.ready().await`; Read-capable plugins inspect it automatically.
The runtime rejects readiness for stale generations.

Retain a `Registration` token for each concrete implementation. Explicit
`unregister().await` reports removal; drop schedules best-effort cleanup when a Tokio
runtime is available. Keep the connection alive through explicit cleanup when removal
must be confirmed. Already-admitted work retains its original handler. The SDK keeps
one immutable handler table entry per concrete type per session, including retired
entries; replacement uses a fresh connection. This avoids assigning delayed calls
to a replacement handler without a wire handler epoch. Entries are bounded by
`max_incoming * 16` across the connection.

Reconnect by creating a new `Client`, obtaining fresh worlds, registrations,
readiness and subscriptions. Nothing is replayed automatically, including ambiguous
mutations. Persistent runtime entities remain independent of connection lifetime.
Blob references use the SDK-owned codec; incremental durable blob HTTP access remains
the separate [blob API](https://github.com/ardo314/framework/blob/main/docs/blobs.md).

The socket integration suite covers generated/dynamic APIs, nested calls,
cancellation, bidirectional streams, HTTP values, event/query notifications, capability
restrictions, stale handles, fingerprint rejection and all 58 shared value vectors.

## Tests and generated binding migration

Run `cargo test -p framework-sdk` for the SDK's scripted-peer tests and all
58 shared encoding vectors. From the repository root, acceptance against the
standalone runtime executable runs with:

```sh
cargo build -p framework-runtime --bin framework-runtime --locked
cargo test -p framework-sdk --test integration --locked
```

See [SDK integration](../../docs/sdk-integration.md) for process supervision,
restart coverage and the Python/TypeScript suites.

Generated SDK bindings expose `SCHEMA_ROWS: &[SchemaRow]`, containing canonical
JSON and fingerprints, and `SCHEMA_SOURCES: &[SchemaSource]` for checked remote
installation. Regenerate older SDK bindings with `framework-schema generate-rust-sdk`.
Pass the rows to `world_with_schemas` for local reflection, or the source closure
to `ensure_schema` for imperative startup. SDK metadata/value/handle types are owned by `framework-sdk`;
applications must import them from the SDK, rather than core or server crates.
