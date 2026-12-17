# Large finite typed invocation values

`Peer::invoke`, `Peer::start_invocation` and `IncomingCall::respond` use the same
IDL types and schema-directed CBOR for small and large ordinary values. When both
participants negotiate HTTP support, operation bodies above half the inline message
message limit travel over HTTP. Small bodies stay inline. HTTP transports complete
finite bodies; ongoing incremental application processing uses streams, and durable
content remains a separate blob concern.

This implementation covers Invoke arguments, Dispatch arguments, Dispatch results
and Invoke results. Other world operations, events and stream-item frames keep
their existing frame/item limits. The [TypeScript SDK](typescript-sdk.md) applies this
transport to dynamic/generated calls and Node implementation replies.

## Negotiation and wire mapping

Hello offers `framework-value-cbor-v1` and optionally
`framework-value-cbor-v1+http-v1` in its value-profile list. If the optional profile
is offered, the server selects and echoes it. The value encoding itself is unchanged.
`PeerConfig::http_transfers` defaults to true; set it false for inline-only sessions.
Older peers offering only the ordinary profile continue to work. A call whose large
arguments cannot fit a legacy owner's frame limit fails before dispatch with
`message_limit`; a large result for a legacy caller fails with `result_limit`.

A temporary reference uses the ordinary envelope header, with bit `0x8000` set on
the operation code. Its body is `[token:bytes, encoded_body_length:u64]`. Token is
24 independently random bytes. Only Request/Reply for Invoke (20) and Dispatch (22),
with nonzero IDs and explicit world context, support this representation. The body
retrieved over HTTP is the complete original operation-specific CBOR body, including
its normal invocation metadata or result wrapper. Clearing the operation bit restores
the original envelope. Correlation IDs and request ordering retain their existing rules.

The host router exposes `PUT`, `GET` and `DELETE /v1/transfers/{token_hex}`. Tokens
and digests use lowercase hexadecimal. HTTP requests include `x-framework-session`,
the lowercase hex encoding of the live 24-byte session credential. Session IDs are
independent random values, not predictable counters. Neither a token alone nor a
previous session authorizes a transfer. Host-issued grant tokens remain in Hello.
Do not log session credentials or put them in URLs.

Uploads include:

| Header | Meaning |
| --- | --- |
| `content-length` | Exact encoded body size, checked against admission limits |
| `x-framework-sha256` | SHA-256 of those exact bytes |
| `x-framework-world` | Authorized world handle |
| `x-framework-operation` | Original Invoke or Dispatch code |
| `x-framework-kind` | Request 0 for Invoke upload, Reply 1 for Dispatch result upload |

Upload preparation precedes allocating a client request ID. Its random token binds
the staged body to that session, world, operation and direction, and is consumed by
exactly one subsequent matching session operation. No application operation is
admitted or executed merely by uploading. Once the Invoke arrives, ordinary
authorization, owner selection, lifecycle, deadline and schema checks still apply.
The relative invocation deadline begins at admission, after upload preparation.

Downloads also include `x-framework-world`, `x-framework-operation`,
`x-framework-kind` and `x-framework-id`; all must match the server-issued reference.
The response carries the exact content length and `x-framework-sha256`. Clients check
length and digest before exposing decoded metadata or values. Server uploads are
also checked before publishing a handle. References are single-use: consuming a
download or uploading-body reference retires it. There are no range requests,
redirects, automatic retries, replay or reconnect resume.

Malformed headers return 400, invalid sessions 401, forbidden world/capability or
Origin 403, unavailable download handles 404, withdrawn uploads 410, duplicate staged
tokens 409, exhausted/oversized upload admission 413, expired upload I/O 408 and
length/integrity mismatch 422. Invalid incoming session references close that
session rather than execute a partial operation. A failed native download terminates
the affected wait or reports a Dispatch failure without replaying application work.

## Lifetime and resource bounds

Transfers are transient. Consumption, explicit withdrawal, cancellation, deadline,
world stop, session disconnect and expiry retire affected handles. Cancelling an
admitted invocation withdraws its pending dispatch/result bodies. Pausing allows
admitted work to finish. A returned result can still be downloading after server-side
execution has completed; a subsequent caller cancellation withdraws that result.
Dropping a preparation future attempts HTTP withdrawal and aborts its socket work;
expiry bounds cleanup if that withdrawal cannot reach the server. An upload which
has not yet produced an Invoke is staging, not admitted world execution, and expires
independently of world pause/stop. Reconnection supplies fresh session authority.

Server defaults are a 1 MiB inline message limit, 64 MiB maximum encoded HTTP body,
128 MiB total reserved transfer bytes, eight simultaneous reservations and 60 seconds
transfer lifetime/I/O timeout. Configure `max_bulk_bytes`, `bulk_total_bytes`,
`max_transfers` and `transfer_ttl` explicitly for larger workloads. The hard body
ceiling is 2 GiB and aggregate reservation ceiling is `u32::MAX` bytes. Limits count
encoded wrappers, so leave room beyond the application payload size. Forwarding
may overlap incoming and outgoing reservations; allow at least two body capacities
and two reservations for a maximum-sized round trip.
Admitted dispatch/result download lifetimes are also capped by the invocation deadline.

Quota covers staged bodies, uploads, downloads, background hashing and HTTP frames
still retaining their backing allocation. Server output queues contain small references
for large bodies. Download frames are at most 64 KiB. Transfers fail admission rather
than wait while holding world access. Socket I/O and hashing run outside world locks;
the message reader continues handling controls while HTTP futures run independently.
Dispatch identities are reserved when their references arrive, so a later small
dispatch may complete its preparation first without breaking identity fencing.
Expiry withdraws handle access and stops subsequent body production; memory still
owned by an HTTP transport frame remains charged until that frame is released.

These are whole finite values: callers, implementations and schema decoding may
allocate a full value, and metadata wrapping can create additional bounded copies.
The transfer byte quota is not a process-wide memory/RSS cap. Concurrent invocation,
peer queue and value limits also bound those allocations. Runtime call inspection
validates packed byte encodings without copying their full payload into dynamic
values. Use explicit streams or future blobs when applications need incremental access.

The current native HTTP adapter shares the HTTP session endpoint's authority and uses
HTTP/1. Direct TLS remains an deployment concern, as for the existing
native HTTP session configuration. Browser HTTP Origin checks use the same exact
allowlist as session bootstrap. The transfer route supplies OPTIONS/CORS headers only for
allowed origins, including the digest header needed by browser clients.

## Workload checks

Routine tests exercise 1 KiB inline and 2 MiB HTTP typed arguments/results alongside
control requests, malformed/foreign/duplicate handles, integrity and size failures,
slow upload admission, cancellation, expiry, disconnect, quota retention and legacy
owners. The memory-intensive 1 GiB acceptance test is explicit:

```sh
cargo test --release -p framework-runtime tests::network::invocations::bulk::one_gib -- --ignored --nocapture
```

It configures roughly 1 GiB plus wrapper allowance per body and two body capacities
on the server, sends a `list<u8>` method argument, returns the same type, verifies
the payload and checks that controls continue to complete. Its printed timings and
control counts describe that run, not a latency or throughput guarantee.
