# Framework TypeScript SDK

Authenticated inline world state, structural queries, directed relationships,
declarations, lifecycle/instance diagnostics, schema installation/source/refresh and generated/dynamic ordinary values
for Node and modern browsers. Both environments use the same Client/World API.
Generated components provide typed get/set/remove/query helpers and mixed ordered projections.
Bounded query/instance subscriptions and lifecycle observers support async iteration,
explicit continuity loss and cancellation in both environments.
Typed application event sources and generated inherited helpers support live Node/browser
subscriptions; native owners publish through the Node entry point with host ownership/readiness checks.
The explicit CallValueCodec encodes transient stream declarations. Dynamic live caller
scopes provide bounded senders/receivers, credit/backpressure and invocation cancellation
in Node and browsers. Native `registerStreaming()` supports dynamic stream implementations,
including nested/self calls and post-result cancellation. Generated clients and Node
implementations preserve typed stream handles and nominal payloads through linked contracts.
Generated executable contracts and clients support ordinary calls. Native registration,
readiness and dispatch use the same package's Node-only `@framework/world-sdk/node` entry point.
Finite invocation arguments/results transparently use bounded, session-authenticated HTTP
transfers when negotiated; world state, events and stream items retain their current limits.
World-scoped durable blobs support incremental uploads, bounded ranges and verified
chunk iteration in Node and browsers. Full SDK conformance/workload coverage remains unfinished. The ESM package has no runtime dependencies. Build with `npm ci` and `npm run build`.
See [the SDK guide](../../docs/typescript-sdk.md) for mappings and current scope.

Generate typed values from the repository root with `cargo run -p framework-schema
-- generate-typescript <input>... --output bindings.ts`, supplying the complete exact
dependency set. Compile the generated ESM alongside the consumer application.

Run `npm test` for acceptance against a freshly compiled Rust schema bundle and the
packed, installed npm distribution. Install Chromium with `npx playwright install
chromium` first. The same suite runs in Node and a real headless browser. An
installed browser can be selected with `FRAMEWORK_BROWSER_CHANNEL=msedge` (or
`chrome`). Rust/Cargo is required for generating reflection and running the loopback
runtime host. Tests cover real Node/browser reads and writes, revision conflicts,
structural/graph queries, ordered optional projections, cross-session/world isolation,
persistent declarations/lifecycle/diagnostics, schema control with Rust source roundtrips,
raw browser execution denial and malformed peer frames.
