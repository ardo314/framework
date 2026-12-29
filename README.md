# Framework

A schema-driven framework for independent plugins and inspectable, portable worlds.

Start the runtime and browser inspector together with Docker:

```sh
docker compose up --build -d --wait
```

Open `http://127.0.0.1:8080`. See [Docker setup](docs/docker.md) for the browser
credential, persistent storage, image builds and configuration.

To start the same stack with the camera-free Zivid plugin:

```sh
docker compose -f compose.yaml -f compose.plugins.yaml up --build -d --wait
```

Architectural decisions are in [docs/ARCHITECTURE](docs/ARCHITECTURE). The complete
handoff is tracked in [Milestone 1](https://github.com/ardo314/framework/issues/31).
Each feature issue records its dependencies, acceptance criteria and continuation
state. See [AGENTS.md](AGENTS.md) before resuming development.

## Start the runtime

```sh
cargo run -p framework-runtime -- init
cargo run -p framework-runtime -- nats-config > runtime.nats.conf
nats-server -c runtime.nats.conf
```

Setup writes `runtime.local.json` with fresh native/browser credentials. The runtime
listens at `http://127.0.0.1:7760/v2/sessions`, stores worlds and blobs in `framework-data`,
and reports health at `http://127.0.0.1:7760/health`. SDKs and the inspector connect
to this independent process. Ctrl+C checkpoints state and stops it. See
[runtime configuration and operations](docs/runtime.md) for credentials, schemas,
quotas, recovery and browser origins.

With the broker running, start `cargo run -p framework-runtime -- serve` in another
terminal. See [Core NATS sessions](docs/nats.md) for deployment, existing configuration
migration and the transport contract.

## Schema compiler

The compiler parses and validates extended IDL, links explicitly supplied versioned
packages, emits reflection/canonical package artifacts with dependency-aware SHA-256
fingerprints, and generates transport-independent Rust bindings. Rust 1.85 or newer
is required.

```sh
cargo run -p framework-schema -- check examples/schemas/sensors
cargo run -p framework-schema -- compile examples/schemas/sensors
cargo run -p framework-schema -- compile examples/schemas/sensors --output schema.json
cargo run -p framework-schema -- link schema/tests/fixtures/linked/types.framework schema/tests/fixtures/linked/api.framework schema/tests/fixtures/linked/device.framework --output bundle.json
cargo run -p framework-schema -- generate-rust examples/schemas/sensors --output bindings.rs
```

`check` succeeds silently. `compile` emits local reflection JSON. `link` resolves all
supplied packages and emits their canonical schemas and fingerprints in a bundle.
Output goes to stdout or the selected file.
`generate-rust` accepts the same explicit package inputs as `link` and emits Rust
values, nominal IDs, typed references, event metadata and stateless function traits.
Failures return a nonzero exit code and `path:line:column: reason` on stderr.
Invalid schemas are rejected before an existing output file is changed.

This source language is provisional Framework IDL, not standard WIT. The existing
`framework-schema-local-v0.1` reflection output remains separate from the new
`framework-schema-ir-v0.1` canonical representation and
`framework-schema-bundle-v0.1` linked output. These versioned implementation formats
do not establish automatic compatibility, migrations or wire encoding.
See [the compiler reference](docs/schema-compiler.md) and
[package linking and fingerprints](docs/schema-packages.md) for implemented rules.
The [Rust binding reference](docs/rust-bindings.md) describes generated names and the
SDK integration contract. Generated code needs only the Rust standard library.

The [standard schema packages](docs/standard-schemas.md) live outside the core and
are installed explicitly per world. Generated Rust SDK examples demonstrate Name
components and right-handed f64 geometry using millimetres, radians and rotation vectors.
The [zivid_plugin Python example](examples/zivid_plugin/README.md) implements the
camera PNG interface and a Zivid-specific native frame method.
The [Rust math plugin](examples/math_plugin/README.md) implements 3D transformation
hierarchies, composed matrices and point conversion over ordinary world components
and relationships.

## SDKs

The independent clients live in `sdks/rust`, `sdks/python` and `sdks/typescript`.
They communicate through the public protocol and canonical schema contracts. No SDK
depends on the Rust core; another runtime language can implement the same contract.
The [Rust SDK guide](docs/rust-sdk.md) covers generated and dynamic world APIs.
SDK integration tests in `sdks/rust/tests` launch the standalone runtime
executable. See [SDK integration](docs/sdk-integration.md) for all SDK test commands.

## Python SDK

The native asynchronous Python client supports exact reflection, generated typed
values and component adapters, structural queries with typed projections, and world
declarations, relationships, diagnostics, lifecycle controls and stateless
plugin execution with generated callable clients, typed subscriptions/events and
streams, HTTP invocation transfers and incremental durable blob access. Generate
bindings with `framework-schema generate-python`. Shared value fixtures and Rust
interoperability tests cover the public state APIs. See [the Python SDK guide](docs/python-sdk.md)
for installation, usage, current limits and the installed-package conformance suite,
including independent process loss and replacement. Merge status is tracked in issue #21.

## TypeScript SDK

The [TypeScript SDK](docs/typescript-sdk.md) shares authenticated inline world
connections, entity/component/revision operations, structural queries, relationships,
declarations, lifecycle/instance diagnostics, schema installation/source/refresh,
exact reflection, generated values and ordinary CBOR between Node and browsers.
Generated component adapters support typed reads/writes and mixed tuple projections;
generated callable contracts support Node implementations and Node/browser invocation,
including bigint mappings. Generate
bindings with `framework-schema generate-typescript`. The installed package is tested
in Node and a real browser against shared fixtures and the Rust runtime, including
server-enforced browser execution denial.

The [browser inspector](docs/inspector.md) connects through that public SDK to browse
authorized worlds, live entities, schemas and runtime availability, and edit components
with revision checks. It also invokes reflected methods with explicit stream controls and observes typed
application events in read-only sessions. Build its assets and start its Node backend:

```sh
npm ci --prefix sdks/typescript
npm run build --prefix sdks/typescript
npm ci --prefix apps/inspector
npm run build --prefix apps/inspector
npm start --prefix apps/inspector
```

## Local world engine

`framework-runtime` provides independent in-memory worlds, per-world schema
installation, entities with optional persistent keys, schema-validated component replacement,
idempotent behaviour/service/system declarations, transient registration availability,
typed relationships and explicit reference/deletion rules.
It uses dynamic values rather than requiring generated Rust application types.
See [the world-store reference](docs/world-store.md) for a runnable example and the
explicit v0.1 identifier, value and reference rules.
The [local query reference](docs/queries.md) describes structural filters, bounded
relationship paths, borrowed component projections and local result pagination.
The [mutation reference](docs/mutations.md) describes consistency, component revision
checks and ordered component batches.
The [lifecycle reference](docs/lifecycle.md) explains inactive worlds, immediate start,
per-plugin readiness and cooperative pause/stop behavior.
The [value encoding reference](docs/value-encoding.md) specifies schema-directed CBOR,
resource limits and shared Rust/Python/TypeScript conformance vectors.
The runtime executable exposes authenticated NATS operations for schema reflection,
world state, structural queries and subscriptions, typed application events, registration,
lifecycle messages and bounded behaviour/service invocation with typed duplex streams.
The runtime has no Rust library target or embedding entrypoint.
See [the protocol reference](docs/protocol.md) for wire layouts and limits.
See [invocation semantics](docs/invocations.md) for ownership, cancellation and peer use.
See [subscription semantics](docs/subscriptions.md) for atomic snapshots, ordered changes
and explicit resync after slow consumers or reconnect.
See [application events](docs/events.md) for typed live delivery, ownership and event gaps.
See [typed streams](docs/streams.md) for receiver credit, multiplexing and invocation lifetime.
See [finite HTTP values](docs/http-values.md) for transparent large arguments/results,
temporary session-bound transfers and the opt-in 1 GiB workload test.
See [durable blobs](docs/blobs.md) for immutable filesystem content, world-scoped
access, incremental HTTP upload/range reads, retention and clone sharing.
See [persistence and recovery](docs/persistence.md) for opt-in periodic checkpoints,
memory acknowledgements, crash recovery, blob retention and inactive restoration.
See [world packages](docs/world-packages.md) for complete exports, independent clones,
cross-runtime restore and explicit host-controlled source retirement.

```sh
cargo build -p framework-runtime --bin framework-runtime --locked
cargo test -p framework-runtime
```

## Development

The [native Rust SDK](docs/rust-sdk.md) provides generated and dynamic world APIs,
concurrent stateless registration, cancellation, typed events and stream scopes.
Use `generate-rust-sdk` to generate its adapters; `generate-rust` remains the
dependency-free contract generator.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p framework-runtime --bin framework-runtime --locked
cargo test --workspace
```

The tests cover the handoff example, type resolution, inheritance diamonds and
collisions, persistent-state restrictions, malformed and truncated inputs, ordering,
deep-input bounds, package conflicts/cycles, exact version resolution, transitive
fingerprints, pinned golden vectors and the CLI. Generated Rust is compiled with
warnings denied, exercised in fixture tests and checked against invalid conversions.
The standalone runtime's internal engine/network tests and native Rust SDK are included.
Unfinished milestone work and inspector follow-ups remain tracked in GitHub issues.
