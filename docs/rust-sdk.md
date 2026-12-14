# Native Rust SDK

The SDK lives in [`sdks/rust`](../sdks/rust). Its self-contained
[guide](../sdks/rust/README.md) covers installation, generated and dynamic world
APIs, canonical reflection, execution, streams and tests.

The Rust, Python and TypeScript SDKs implement the public contract independently
of the core. Rust SDK applications do not need the runtime or schema compiler.
Acceptance fixtures in `conformance/rust` launch the standalone runtime executable.
See [SDK integration](sdk-integration.md) for build and test commands.
