# SDK integration against the standalone runtime

Each SDK owns its contract tests under `sdks/<language>/tests`. The suites start
`framework-runtime` as a separate process and use only its public WebSocket/HTTP
interfaces. Python fixture implementations use Python; Node fixtures use TypeScript's
installed Node entry point. Browser tests use real Chromium against the same runtime.
No SDK test suite needs another SDK or imports runtime/compiler implementation types.
The schema CLI generates fresh bindings for Python/TypeScript tests. Compiler and
binding-generation assertions live under `schema/tests`.

Run from the repository root:

```sh
cargo build -p framework-runtime --bin framework-runtime --locked
cargo test -p framework-sdk --locked
python -m pip install ./sdks/python
python sdks/python/tests/run_conformance.py
npm ci --prefix sdks/typescript
npx --prefix sdks/typescript playwright install chromium
npm test --prefix sdks/typescript
```

Set `FRAMEWORK_RUNTIME_BIN` to an absolute executable path to test a different
runtime build. Python/TypeScript also accept `FRAMEWORK_SCHEMA_BIN` for a supplied
schema CLI; supplying both paths skips Cargo entirely in those runners. Rust requires the explicit runtime build above; Python and TypeScript
runners build the default executable before starting tests. CI supplies the exact
runtime executable path from Cargo's JSON build output.

Each suite creates isolated temporary configuration/storage, explicit schemas and
native/browser/read-only credential grants. It starts `serve --config <file>
--shutdown-stdin` on a loopback ephemeral port and checks the advertised endpoint.
Fixture setup, registration, data verification and blob access use public SDK calls.
Shutdown reaps the runtime process before deleting its owned temporary directory.
The Rust restart test reuses storage and checks persisted values, inactive lifecycle
state and stale-context rejection. Real periodic checkpoints remain enabled.

SDK-local encoding vectors pin expected bytes independently of runtime round trips.
Faulty-peer tests cover malformed replies, bounded admission and stream/subscription
failures that a conforming runtime cannot produce. Runtime implementation tests own
host configuration, persistence internals and recovery/collection failure injection.
See [contract coverage](sdk-contract-coverage.md) for the public contract test map.

Immutable blob reads retry HTTP 429 for at most five seconds. Fixture seed uploads
retry only identical content-addressed bytes after temporary admission failures;
application mutations and enclosing invocations are never replayed.
