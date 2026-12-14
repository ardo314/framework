# SDK integration against the standalone runtime

The Rust, Python and Node/browser TypeScript integration suites launch the actual
`framework-runtime` executable as a separate process. They do not embed the runtime
library. Runtime and SDK packages have independent dependency graphs, including
development dependencies.

Run these commands from the repository root:

```sh
cargo build -p framework-runtime --bin framework-runtime --locked
cargo test -p framework-conformance --test integration --locked
python -m pip install ./sdks/python
python sdks/python/tests/run_conformance.py
npm ci --prefix sdks/typescript
npx --prefix sdks/typescript playwright install chromium
npm test --prefix sdks/typescript
```

The Python and TypeScript runners build the runtime executable themselves. Rust
workspace tests require the explicit build first; CI records the executable path
from Cargo's JSON build output in `FRAMEWORK_RUNTIME_BIN`. The Rust launcher also
searches enclosing directories to support Cargo's flat and nested test layouts.
Set `FRAMEWORK_RUNTIME_BIN` to an absolute executable path to test a
different build of the app.

Each fixture writes a temporary versioned configuration, explicit schema files and
native/browser/read-only credential grants. The launcher starts `serve --config
<file> --shutdown-stdin` on a loopback ephemeral port and reads the app's advertised
WebSocket endpoint. Storage and runtime logs stay in that fixture's temporary
directory. Successful Python/TypeScript runs request graceful shutdown; the Rust
restart test stops the process, relaunches it with the same storage and checks
persisted values, inactive lifecycle state and stale-context rejection. Fixture
cleanup reaps child processes and removes only its verified temporary directory.

The Rust helpers for Python and TypeScript are independent SDK plugins connected
to the executable. They seed entities, components, attachments and registrations
through SDK calls, and upload fixture blobs through authenticated public HTTP.
They never open the runtime's store. They independently verify values, events,
invocations and streams produced by the other SDKs. Browser tests run in real
Chromium, using the same executable and its configured Origin restrictions.

The suites retain their generated/dynamic API, authentication, isolation,
invocation, cancellation, lifecycle, subscription, event, stream and HTTP/blob
assertions. Scripted faulty-peer tests and shared encoding vectors remain separate
contract tests. Periodic runtime checkpoints remain enabled. Test consumers retry
immutable blob reads for at most five seconds when storage returns HTTP 429;
they do not replay application mutations or enclosing invocations. The fixture
seeder also retries its fixed, content-addressed blob PUT for at most five seconds
after an HTTP 429 rejection or transient disconnect. This retry is safe because it
reuses identical bytes, digest and world grant. Other HTTP statuses are not retried.

This coverage does not complete issue #26's domain-plugin demonstrations or
workload measurements. Those requirements remain in the issue.
