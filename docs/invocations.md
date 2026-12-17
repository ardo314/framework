# Behaviour and service invocation

Calls address an exact concrete behaviour on an entity or a declared concrete service
singleton in one authorized world. They do not select an arbitrary interface provider.
The host resolves inherited functions, checks the installed package fingerprint and
decodes the parameter tuple before dispatch. It validates encoded return values before
forwarding them. A function without a return uses the empty tuple. IDL `result` errors
are ordinary typed Reply values; framework failures use Error envelopes. Stream-bearing
values use the explicit transient call profile described in [streams.md](streams.md).
Negotiated peers transparently move large finite argument/result bodies over HTTP;
the IDL types and schema checks are unchanged. See [http-values.md](http-values.md)
for thresholds, operation binding, expiry and resource limits.

Admission requires a running world, a ready current owner and available call capacity.
Start does not wait for every plugin to become ready. Invoke is capability 5 and is
independent of native-only Execute, which controls registration and lifecycle reports.
Browser credentials can invoke when explicitly granted Invoke, without registering.

## Ownership and cancellation

Each accepted call retains its original implementation session and execution permit.
Another session cannot register the same concrete type until the owner unregisters or
disconnects. Unregister blocks new calls but permits admitted work to finish on the
still-connected owner. A replacement gets new calls only. No path automatically retries,
reroutes or replays an invocation.

Pause blocks new work and lets existing calls finish. Stop, deadline expiry, explicit
CancelCall and caller disconnect retire the caller wait and notify the implementation's
cooperative cancellation signal. Callee disconnect fails the wait immediately. Stop is
sticky for admitted work across a subsequent start. Late results cannot complete or
revive a retired wait. Completion requires the exact admitted session, world and dispatch
ID, even after unregistration or replacement.

Cancellation does not prove that physical work stopped. Cancelled work keeps its global
and callee slots until the owner completes/fails that dispatch or disconnects. Owners
that ignore cancellation beyond the configured grace period are disconnected, releasing
their transient registrations. New calls fail with `call_limit` when capacity is exhausted.
Deadlines are positive relative milliseconds capped by the host; they include server
validation time and are checked again before accepting a result.

Nested calls have independent identities, deadlines and cancellation. Application code
can propagate a parent's cancellation by dropping or cancelling its child request waits.
The host does not infer a distributed call tree or roll back mutations/side effects.

## Internal runtime test peer

The peer described here is private runtime test support. Applications use the
[independent Rust SDK](rust-sdk.md), not the runtime implementation crate.

`Peer::connect(url, token, capabilities, PeerConfig)` returns a cloneable request handle
and a bounded receiver of `PeerEvent`. The peer performs Hello and runs an independent
duplex driver. Request IDs are assigned in actual queue order, while server Dispatch
requests have their own correlation space. One bounded writer keeps replies, requests
and control frames moving while the reader continues receiving. Application work runs
outside the driver and world locks. No per-call task is spawned by the driver or host.
This is the low-level Rust transport; generated/public world SDKs remain separate.

`start_invocation(world, &Invocation)` returns a `RequestHandle` with an ID and `wait()`.
`invoke` combines those steps. Arguments are schema-encoded tuple bytes, not a generic
serialization of Rust parameters. RequestHandle dropping (including dropping its wait
future) withdraws an Invoke wait and queues CancelCall. `cancel(world, request_id)`
explicitly cancels a call while retaining the correlated framework error. Local request
timeout also requests cancellation. Other dropped requests cannot undo already applied
state changes. Local slots fail immediately with `PeerError::Limit`, avoiding nested
resource wait cycles; a caller with every slot occupied can withdraw a wait to cancel it.

Process `PeerEvent::Invocation(IncomingCall)` in application tasks/futures; the I/O driver
keeps running while those tasks await nested requests. `call.cancellation()` returns a
signal with `reason()` and asynchronous `cancelled()`. Cancellation bypasses the event
queue. After cooperatively finishing work, call `respond(encoded_result)` or `fail(message)`.
Domain errors use `respond` with the declared IDL result encoding. Dropping IncomingCall
reports an implementation failure; receiving a cancellation alone does not acknowledge
that application work stopped. `respond().await` acknowledges local queueing, allowing
a later request on that peer to follow the completion on the wire; it is not a remote
success or durability acknowledgement.

Keep draining the event receiver. A full event/write queue or excess incoming calls
closes the peer instead of blocking its reader. Pending waits fail on disconnect and
incoming cancellation signals receive `transport_disconnected`. `Peer::close()` ends
the local driver; reconnect is a fresh authenticated session without restored calls,
registrations or readiness. The current connector uses the runtime's HTTP session endpoint; TLS termination
and deployment remain host responsibilities.

The loopback [invocation tests](../apps/runtime/tests/network/invocations.rs) demonstrate
self calls, nested calls across two plugins, out-of-order results, simultaneous large
frames, permission/schema validation, replacement, cancellation, deadlines, teardown,
capacity limits and forged-response fencing. Wire layouts and default host bounds are
in the [protocol reference](protocol.md).

Stream-bearing calls use [typed invocation streams](streams.md). A result can arrive
before streams finish; their invocation slot, owner binding and original deadline are
retained until EOF acknowledgement or abort. Pause permits their completion, while
stop/cancellation/disconnect/deadline abort them. Stream scopes do not migrate to a
replacement implementation or resume after reconnection.
