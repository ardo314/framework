# Native Rust SDK

Core NATS sessions use the runtime's HTTP session endpoint. See
[Core NATS setup and transport contract](nats.md) for deployment and SDK connection
configuration.

The SDK lives in [`sdks/rust`](../sdks/rust). Its self-contained
[guide](../sdks/rust/README.md) covers installation, generated and dynamic world
APIs, canonical reflection, execution, streams and tests.

The Rust, Python and TypeScript SDKs implement the public contract independently
of the core. Rust SDK applications do not need the runtime or schema compiler.
Integration tests in `sdks/rust/tests` launch the standalone runtime executable.
See [SDK integration](sdk-integration.md) for build and test commands.

## Metadata pages

`RemoteWorld::browse` takes a `BrowseRequest::new(BrowseKind::Entity)` (default
limit 100). Specify `search`, `limit` and the previous page's `next` key as `after`
to traverse metadata in increasing key order. Components require a world-bound
entity, behaviours may restrict to one, and service, system and report browsing
use world-wide metadata ranges. Each read is consistent. Restart a traversal to
see insertions behind the cursor. A short or empty page may have a continuation.

`RemoteWorld::subscribe_browse` returns a `BrowseSubscription` with its initial
`current()` page. Pass `Diagnostic::Notification` values from the client's
diagnostic receiver to `decode`. A matching update replaces the current page and
sequence. Explicitly `unsubscribe().await` before discarding the subscription.
The SDK invalidates its current page on disconnect, sequence gap or matching
subscription termination. Abandoning an uncertain subscription acknowledgement
ends the client session. See [the wire contract](protocol.md#bounded-metadata-browsing).

Use `RemoteWorld::relationship_type` to resolve an installed relationship ID
into a world-bound `RelationshipType` for a structural query path.

## Generated native plugins

For imperative initialization, connect using `PluginClient::connect` with
Read, Write, InstallSchema and Execute. Its world exposes the ordinary
`RemoteWorld` API and the following attachment helpers:

```rust,ignore
let client = PluginClient::connect(url, credential, &capabilities, Default::default()).await?;
let world = client.world(1).await?;
world.ensure_schema(examples_zivid::SCHEMA_SOURCES).await?;
let entity = world.get_or_create_entity("example:camera:1", None).await?;
entity.attach_behaviour(zivid_camera::bind_instance(Camera::new())).await?;
client.run(async { tokio::signal::ctrl_c().await.map_err(|_| framework_sdk::Error::Closed) }).await?;
```

`Camera` implements the generated `InstanceImplementation` trait with `&self`
methods. `bind_instance` creates the typed adapter. `attach_service` and
`attach_system` accept the corresponding adapters at world scope. Explicit
registration and stateless generated `Implementation` traits remain supported.

Host lifecycle control is separate from plugin attachment and setup.

Use `generate-rust-sdk <root> --recursive-dir <directory>` to generate independent
bindings crates for the root and its exact schema dependencies. Use
`--distribution-dir` to emit just the root crate, including its exact generated
dependency requirements. Use
`--package-dir src` when maintaining the manifest yourself. A Zivid consumer
depends on `examples-zivid`, whose manifest pins `examples-camera`; the
repository workspace includes the generated crates and resolves their dependencies
through local Cargo patches. `scaffold-rust` generates an editable handler skeleton
that imports the root bindings crate. For single-file bindings, use `scaffold-rust --linked`.
Implement the generated traits, then pass the
concrete registration adapters to `framework_sdk::run_plugin`. The runner reads
`FRAMEWORK_URL`, `FRAMEWORK_CREDENTIAL` and `FRAMEWORK_WORLD`, registers
implementations in the selected world, renews readiness on lifecycle changes and
closes the session on shutdown. `serve_plugin` accepts explicit configuration and
a shutdown future for embedding. Hosts manage schemas, persistent instances and
world lifecycle independently.
