# Core NATS sessions

The runtime and all SDKs support Core NATS sessions. The existing world operations,
schema-directed CBOR values, invocation ownership, event/subscription semantics and
credit-controlled invocation streams are preserved. NATS does not store world state
or replay calls. Finite transfers and durable blobs still use the runtime's HTTP host.

The migration is tracked in [#105](https://github.com/ardo314/framework/issues/105).
The runtime requires NATS configuration. It exposes `/v2/sessions` and HTTP bulk/blob
routes, and does **not** expose `/v1/ws`. Legacy WebSocket support remains in SDKs
for protocol fixtures and older servers; the standalone runtime uses NATS only.

## Run locally

Install `nats-server` (the acceptance suites use 2.15.4), then:

```powershell
cargo build -p framework-runtime
target/debug/framework-runtime init --config runtime.local.json
target/debug/framework-runtime nats-config --config runtime.local.json > runtime.nats.conf
nats-server -c runtime.nats.conf
```

In another terminal:

```powershell
target/debug/framework-runtime serve --config runtime.local.json
```

The runtime prints `http://127.0.0.1:7760/v2/sessions`. Pass that URL and a credential
from the runtime configuration to the Rust, Python or TypeScript SDK's existing
`connect` method, or enter them in the inspector. Node uses native NATS TCP; browser
clients use the configured NATS HTTP session URL. Browser credentials cannot register
implementations, including through raw protocol operations.

`init` (`init-nats` is an alias) creates fresh credentials and an account signing seed without overwriting
an existing file. Both the runtime and generated broker configuration contain secrets.
The generated broker configuration listens only on loopback. Its native and browser
ports default to 4222 and 9222. The browser Origin allowlist comes from
`network.allowed_origins`; the same allowlist protects HTTP bootstrap and bulk access.
The inspector's default Origin is `http://127.0.0.1:8080`.

## Deployment configuration

The runtime's required `nats` object has these fields:

| Field | Meaning |
| --- | --- |
| `url` | Native broker address (`nats://` or `tls://`), used by the runtime. |
| `client_url` | Optional native SDK address; defaults to `url`. Use this when the runtime's internal broker address differs from the client-visible address. |
| `browser_url` | Browser-visible broker address (`ws://` or `wss://`). |
| `service_user`, `service_password` | Runtime broker identity, exempt from the session auth callout. Never distribute it to plugins. |
| `issuer_seed` | Account NKey seed trusted by the broker's auth callout configuration. |
| `heartbeat_interval_ms` | Session heartbeat period, default 1000 ms, range 1..3600000. |

`nats-config` renders a **local loopback** configuration. Remote hosts configure their
own TLS, public addresses and credentials. The Rust SDK's HTTP transport currently
supports plain HTTP; use the existing trusted network/HTTP boundary for Rust clients.
Python and TypeScript support HTTPS bootstrap; an HTTPS browser bootstrap requires
a `wss://` broker endpoint.

The broker uses a `FRAMEWORK` account and a `SYS` system account. It exports only
`$SYS.ACCOUNT.FRAMEWORK.DISCONNECT` from SYS into FRAMEWORK. The runtime consumes
that advisory to release a disconnected participant's registrations promptly. Client
credentials cannot subscribe to this advisory. Configure the auth callout with the
runtime's issuer public key, its service user as the sole bypass identity, and
FRAMEWORK as its account. The broker payload limit must include at least 1024 bytes
beyond `network.max_message_bytes` for NATS headers; the generated configuration
sets that margin automatically.

If the runtime loses its broker connection, it retires sessions, checkpoints and exits
with an error. Restart the runtime and explicitly create fresh SDK clients. Pending
mutation outcomes may be unknown; no mutation or invocation is automatically retried.

## Session contract

1. POST the existing binary CBOR Hello envelope (request ID 1) to `/v2/sessions`, with
   `Content-Type: application/octet-stream`. Bootstrap enforces the Origin allowlist,
   credential classification, world grants, capability intersection and session limits.
   Responses are never cached. Framework authentication failures use HTTP 401 with
   a bounded CBOR error envelope.
2. A successful JSON response contains `url`, `browser_url`, `token`, `input`, `output`
   and `idle_timeout_ms`. The token is a fresh one-use broker credential, separate
   from the runtime session secret used for HTTP bodies. Subjects are
   `fw.v2.<48 lowercase hex digits>.in` and the matching `.out`.
3. Connect to NATS with that token. The runtime verifies the broker's signed auth
   request and issues a user JWT permitting publication only to `.in` and subscription
   only to `.out`. A token authorizes one connection. Sessions with Execute permission
   are restricted to NATS `STANDARD` connections; WebSocket connections cannot use them.
4. Subscribe to `.out` and flush the subscription before publishing an empty `.in`
   message with `Framework-Control: ready` and `Framework-Sequence: 1`. The first
   server message is the existing CBOR Hello reply, with output sequence 1.
5. Each direction has its own strictly increasing transport sequence, including
   controls, in the `Framework-Sequence` NATS header. Ordinary payloads contain the
   existing CBOR envelope. `Framework-Control: ping` carries an 8-byte challenge;
   `pong` echoes it. `close` is terminal. Gaps, duplicates, malformed controls, overflow
   and missing heartbeat responses terminate the session.

The input subscriber exists before bootstrap returns. Bootstrap sessions expire if
the connection/ready handshake does not complete within `network.handshake_timeout`.
Disconnect advisories bind to the exact broker server/client pair, never a reusable
credential name. Heartbeats cover missed advisories and runtime loss. The client idle
limit is three NATS heartbeat periods plus `network.io_timeout`.

## Acceptance tests

Install the pinned broker with `python tools/testing/install-nats.py`; set
`NATS_SERVER_BIN` to the printed executable path. The independent SDK/inspector
process suites start their own isolated brokers. Run the normal
Rust workspace checks, `python sdks/python/tests/run_conformance.py`,
`npm test --prefix sdks/typescript`, and `npm test --prefix apps/inspector`.
The Rust `nats` integration test always uses a real broker and also checks one-use
credentials, private subjects, forged publications and sequence-gap termination.

## Existing configurations

An old configuration without `nats` is rejected before world storage is opened.
Generate a separate temporary configuration with `init --config NEW_FILE`, then copy
only its `nats` object into the existing configuration. Preserve the existing
`credentials`, `worlds`, schema paths and `data_dir`. Generate the broker configuration
from that updated file and start the broker before the runtime. No checkpoint/value
format changes or world export/import are required. Do not replace an existing world
configuration with the empty world generated by `init`.
