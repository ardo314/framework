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

## Generated native plugins

Use `generate-rust-sdk --distribution-dir <directory>` to generate an independent
bindings crate including its exact generated dependency requirements. Use
`--package-dir src` when maintaining the manifest yourself. A Zivid consumer
depends on `examples-zivid`, whose manifest pins `examples-camera`; the
repository workspace includes the generated crates and resolves their dependencies
through local Cargo patches. The linked
single-file output and `scaffold-rust` can also generate a handler skeleton.
Implement the generated traits, then pass the
concrete registration adapters to `framework_sdk::run_plugin`. The runner reads
`FRAMEWORK_URL`, `FRAMEWORK_CREDENTIAL` and `FRAMEWORK_WORLD`, registers
implementations in the selected world, renews readiness on lifecycle changes and
closes the session on shutdown. `serve_plugin` accepts explicit configuration and
a shutdown future for embedding. Hosts manage schemas, persistent instances and
world lifecycle independently.
