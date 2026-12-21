# SDK contract coverage

The compatibility boundary is the standalone runtime. Each SDK owns local fixtures,
implementation peers and assertions. No SDK suite invokes another SDK. These tests
exercise the protocol documented in [protocol.md](protocol.md), including generated
and dynamic client paths where supported. Runtime/compiler code is not imported.

Paths below are relative to each SDK's `tests` directory. TypeScript's caller suites
also run in Chromium; native registration/publication assertions run in Node because
browsers cannot own implementations.

| Contract surface | Rust | Python | TypeScript |
| --- | --- | --- | --- |
| Hello, credentials, capabilities, worlds, fresh sessions, context fencing | `integration.rs`, `runtime_contract/mod.rs`, `peer.rs` | `test_runtime.py`, `test_peer.py`, `test_execution.py` | `online.mjs`, `session.mjs`, `execution.mjs` |
| Canonical reflection, exact fingerprints, schema install/rollback, source export | `runtime_contract/mod.rs`, `integration.rs`, `contract.rs` | `test_world.py`, `test_generated.py`, `test_values.py` | `schema-control.mjs`, `session.mjs`, `generated.mjs` |
| Entity/component mutations, absent values, revisions, conditional conflicts | `integration.rs`, `runtime_contract/mod.rs` | `test_runtime.py`, `test_generated.py`, `test_world.py` | `online.mjs`, `component-adapters.mjs`, `world-state.mjs` |
| Structural queries, optional projections, directed relationships, world isolation | `runtime_contract/mod.rs`, `integration.rs` | `test_world.py`, `test_world_peer.py` | `queries.mjs`, `component-adapters.mjs` |
| Bounded metadata browse pages, exact attachment identities, page observations and keyset progression | `runtime_contract/mod.rs` | `test_subscriptions.py` | `queries.mjs` |
| Attach/detach, service/system declaration/removal, availability and diagnostics | `runtime_contract/mod.rs`, `integration.rs` | `test_world.py`, `test_execution.py` | `world-state.mjs`, `node-subscriptions.mjs` |
| Lifecycle, readiness, stop/pause, checked registration/unregistration | `integration.rs`, `runtime_contract/mod.rs` | `test_execution.py`, `test_world.py` | `execution.mjs`, `node-execution.mjs`, `world-state.mjs` |
| Invoke/dispatch, inherited methods, nominal/domain results, nested calls | `integration.rs` | `test_execution.py`, `test_conformance.py` | `execution.mjs`, `conformance.mjs` |
| Call cancellation/deadlines, admitted owner, replacement/disconnect, no replay | `integration.rs`, `peer.rs` | `test_execution.py`, `test_execution_peer.py`, `test_conformance.py` | `node-execution.mjs`, `execution.mjs`, `conformance.mjs` |
| Query/instance subscriptions, unsubscribe, sequence/context fencing | `integration.rs`, `runtime_contract/mod.rs` | `test_subscriptions.py`, `test_subscriptions_peer.py` | `subscriptions.mjs`, `node-subscriptions.mjs`, `subscriptions-peer.mjs` |
| Typed event sources, publication, ownership, subscription and lifecycle | `integration.rs` | `test_subscriptions.py`, `test_subscriptions_peer.py` | `events.mjs`, `node-events.mjs`, `events-peer.mjs` |
| Transient stream values, credit/items/EOF/finish/cancel, nested streams | `integration.rs`, `contract.rs` | `test_streams.py`, `test_streams_peer.py` | `streams.mjs`, `node-streams.mjs`, `generated-streams.mjs`, `call-values.mjs` |
| Finite HTTP invocation arguments/results, inline negotiation and size bounds | `integration.rs`, wire unit tests | `test_transfers.py`, `test_transfers_peer.py` | `transfers.mjs`, `transfers-peer.mjs` |
| Durable blob bytes, ranges, digest identity, session/world authorization | `runtime_contract/mod.rs` (public HTTP using SDK session) | `test_transfers.py`, `test_transfers_peer.py` | `blobs.mjs`, `blobs-peer.mjs` |
| Fixed value mappings, malformed CBOR, limits, nominal/reference scope | `contract.rs`, `integration.rs` | `test_values.py`, `test_runtime.py`, `test_generated.py` | `shared.mjs`, `generated.mjs`, `call-values.mjs` |
| Bounded admission, malformed replies, notification loss, teardown | `peer.rs`, `integration.rs`, wire unit tests | `test_*_peer.py` | `session.mjs`, `*-peer.mjs` |

Schema parsing, linking, canonicalization, CLI atomic output and code generation are
owned by `schema/tests`, not SDK integration infrastructure. Python/TypeScript suites
consume freshly generated bindings through the schema executable. Rust uses pinned
bindings whose generation is checked by the schema package.

Host-only operations (world import/export/clone, checkpoint recovery, collection,
configuration and operational quotas) have runtime-owned tests. They are not SDK
protocol operations. The Rust SDK currently exposes several world operations through
`request_raw` and durable blobs through public HTTP with its live session credential;
the corresponding tests exercise those boundaries without claiming convenience APIs.
The Python schema-source export case exercises operation 33 through its low-level
request boundary; it does not imply a source-export convenience method.
The legacy unchecked registration operation 14 is runtime compatibility behavior;
current SDKs use checked registration operation 34.

The table identifies executable coverage by surface; it is not a claim that every
combination of inputs or operational failures is exhaustively tested. Broader domain
examples and workload measurements remain tracked in GitHub issue #26.
