# TypeScript SDK

Core NATS sessions use the runtime's HTTP session endpoint. See
[Core NATS setup and transport contract](nats.md) for deployment and SDK connection
configuration.

`@framework/world-sdk` is an ESM package for Node 22+ and modern browsers with
BigInt, Web Crypto, structuredClone, TextEncoder/TextDecoder and DataView support.
It has no runtime dependencies. The shared entry point has no Node-specific imports;
`@framework/world-sdk/node` is a separate Node-only entry point in the same package.
It implements authenticated
NATS sessions, component state, structural queries, relationships,
generated/dynamic ordinary values, persistent declarations, lifecycle targets and
instance diagnostics, lifecycle observation, query/instance subscriptions, schema control,
ordinary invocation, typed application events and Node implementation registration/dispatch.
An explicit transient call-value codec and live dynamic stream callers are available
in Node and browsers, with dynamic and generated stream implementation authoring in Node.
Finite invocation bodies transfer over HTTP when negotiated. World-scoped durable
blob uploads, bounded range reads and verified chunk iteration use the same session
HTTP authority. The installed-package suite covers combined SDK interoperability and
actual Node process loss/rebinding; broader prototype/workload measurements belong to
[issue #26](https://github.com/ardo314/framework/issues/26).

### Imperative native plugin startup

The Node entry point exports `PluginClient`, which uses Read, Write,
InstallSchema and Execute by default. Generated packages supply checked source
closures and a stateful abstract `Instance` class for each executable type.

```typescript
import { PluginClient } from "@framework/world-sdk/node";
import { SCHEMA_SOURCES, zivid_camera } from "@examples/zivid";

class Camera extends zivid_camera.Instance {
  getColor2d() { return new Uint8Array([1]); }
  getZividFrame() { return new Uint8Array([2]); }
}

const client = await PluginClient.connect(url, credential);
const world = await client.world(1n);
await world.ensureSchema(SCHEMA_SOURCES);
const entity = await world.getOrCreateEntity("example:camera:1");
await entity.attachBehaviour(new Camera());
await client.run();
```

The corresponding world methods are `attachService` and `attachSystem`.
`PluginWorld.world` gives access to the ordinary world client. Execution
attachment is available in the Node-only entry point; browser state APIs can
ensure supported schemas and keyed entities with authorized capabilities.

Build and pack the local distribution:

```sh
cd sdks/typescript
npm ci
npm run build
npm pack
```

Install that tarball in a consumer project. Import from `@framework/world-sdk` in
Node or a browser bundler. For native browser ESM, serve the contents of `dist`
together and import `index.js` by URL; its relative modules must remain adjacent.
The package has not been published to a registry by this workflow.

## Authenticated world state

Node and browsers use the same `Client` and `World` APIs and the platform's native
NATS. A host supplies the endpoint, bearer credential and authorized world
handles. Credentials are sent in Hello, never in the URL. The default requested
capabilities are Read and Write; the host determines the granted intersection.
Browser credentials and any connection carrying an Origin cannot gain Execute,
including raw registration attempts with native credentials. Browser hosts must
allow the application's exact Origin.

```typescript
import { Client, Capability, RemoteError } from "@framework/world-sdk";

// runtimeUrl and credential come from the runtime deployment configuration.
const client = await Client.connect(runtimeUrl, credential, {
  capabilities: [Capability.Read, Capability.Write],
  timeoutMs: 10000, maxPending: 32,
});
try {
  const world = await client.world(client.worldHandles[0]!);
  // This example assumes the host installed test:sdk@1.0.0/counter { value: u64 }.
  const entity = await world.createEntity();
  const counter = "test:sdk@1.0.0/counter";
  const before = await world.getComponent(entity, counter);
  await world.setComponent(entity, counter, { value: 9007199254740993n }, before.revision);
  const after = await world.getComponent(entity, counter);
  console.log(after.value); // { value: 9007199254740993n }
  await world.removeComponent(entity, counter, after.revision);
  await world.deleteEntity(entity);
} catch (error) {
  if (error instanceof RemoteError) console.error(error.code, error.message);
  else throw error;
} finally { client.close(); }
```

`world(handle)` loads and verifies installed reflection. Repeated/concurrent loads
share one identity scope; `world.schemas` is a reflection snapshot updated explicitly
by `refreshSchemas()`. `world.codec` supports the
same generated value helpers as an offline codec: pass `value.toDynamic()` to
`setComponent`, or use a generated component's `Value.fromDynamic(read.value,
world.codec)` after checking the value is present. Generated component classes can
also be passed directly to the online APIs described below. A missing component
returns `value: null`, with a revision even for
absence. `removeComponent` returns whether a component was removed.

All entity IDs and world handles are bigint. Create references with
`world.entity(id)`; another world/session's reference is rejected locally even when
its numeric ID matches. Revision tokens are opaque and bound to the exact session,
world, entity and component. Omitting the expected revision writes unconditionally;
passing a read's revision performs a conditional update. `RemoteError.code` can be
`revision_conflict` for a stale revision or `revision_handle` for a host-evicted token.
Read again to obtain a new revision. Closing/reconnecting invalidates old contexts.

Each operation accepts a final `{ timeoutMs, signal }` argument. Deadlines are
positive integer milliseconds (default 10000); a component write/removal places its
optional expected revision before that options argument. A deadline or AbortSignal
ends the caller's wait. An already-sent mutation can still apply. Its correlation
and admission slot remain occupied until the actual reply or disconnect; the SDK
never retries/replays requests or reconnects automatically. `BusyError` reports full
admission or buffered output, `TimeoutError`/`CancelledError` report abandoned waits,
`ClosedError` reports connection loss, and `ProtocolError` reports malformed wire
data. Disconnect rejects pending callers. Each session has an independent bounded
pending table; negotiated host limits can only narrow client limits.

The client offers `framework-value-cbor-v1` and, by default, the optional
`framework-value-cbor-v1+http-v1` profile. A legacy server can select the base profile;
`httpTransfers: false` offers only that profile. Inline-only calls must fit the
negotiated frame limit including envelope overhead. HTTP transfers use the same
schema-directed value encoding, with the finite call byte budget described below.
Codec `limits` also bound reflection, envelopes and ordinary values (default 1 MiB).
Session secrets are not exposed. Lifecycle broadcasts are valid without an observer;
query/instance notifications require an established feed. Unexpected notification/dispatch
families or mismatched correlations close the session. Dispatch and cancellation
notifications are admitted only after the Node execution driver is installed.

## Observing lifecycle and state

`world.subscribeQuery(plan, options?)` captures an atomic initial snapshot in
`feed.current`. The same projection types as `query` preserve ordered optional tuples,
including generated classes and dynamic columns. `feed.next()` and `for await` yield
`QueryChange` objects with bigint `sequence`, `added`, `removed` and `updated` fields.
The SDK applies each whole change to `current`, retaining ascending unique roots.
Encoded equality does not emit a change. Component absence can update an optional
cell or remove membership, depending on the filter. Paths observe endpoint/edge changes.
The captured schema codec and generated class tables remain fixed across explicit refresh.

```typescript
const feed = await world.subscribeQuery({
  filter: { all: [Presence.component(Counter.TYPE_ID)] },
  project: [Counter, Label],
});
try {
  render(feed.current!); // The atomic initial snapshot; not an iterator item.
  for await (const change of feed) {
    console.log(change.sequence, change.added, change.removed, change.updated);
    render(feed.current!);
  }
} finally { await feed.close(); }
```

Here `Presence` comes from the SDK, `Counter`/`Label` are generated component classes
and `render` is application code. `current` reflects the latest received change, so
it can be ahead of an item still waiting in the consumer queue. Earlier snapshots
remain detached. Generated model container mutability follows the ordinary value API.

`world.subscribeInstances(options?)` returns the same kind of handle, initially holding
the entire world's `Instances`. Each iterator item is `{ sequence, snapshot }` and
replaces `current`. Persistent existence, implementation availability and lifecycle reports
remain separate facts. Feeds require Read and work in Node and browsers, including
inactive/paused worlds; they never change lifecycle readiness.

`world.observeLifecycle()` watches future lifecycle broadcasts locally. It sends no
subscription request and starts with `current === null`; iterator items/current are
scoped `LifecycleStatus` values. Its `sequence` is the lifecycle generation. Use
`world.lifecycle()` explicitly for an initial target; an inspect reply is not an
iterator item. When combining inspection and broadcasts, compare generations before
updating application state. Each watcher is world-specific and does not report Ready.

All three handles expose `active`, `current`, `sequence`, `error`, `next()` and
`close(options?)`. They support one pending `next()`; concurrent waits reject with
`BusyError`. There are at most 16 live/pending feeds and lifecycle watchers combined
per SDK session and eight queued items per handle. Retained query observations also
fit codec row, item-work and encoded-byte bounds. These are replaceable SDK resource policies;
server admission and delivery bounds apply independently.

Slow local consumers discard their queue and retained public snapshot immediately:
`active` becomes false, `current` becomes null and iteration throws
`ObservationEnded("resync_required", "local_overflow")`. Query/instance cleanup uses
reserved request admission and validates frames already in flight until the unsubscribe
fence. Server terminals throw the same typed error with `slow_consumer` or
`observation_limit`. Discard old state and create a fresh subscription for a new snapshot.
Lifecycle watchers can be recreated and explicitly inspected. No feed reconnects,
resubscribes or replays automatically. Session failure invalidates all handles and rejects
waiting consumers; malformed correlation, sequence, rows or diagnostics fail the session.

`close()` coalesces concurrent cancellation, waits for the server fence for query/instance
feeds, clears state/queued items and ends normal iteration. Breaking out of `for await`
also closes the handle. Drop alone does not cancel. Unsubscribe uses one of the session's
eight reserved controls, shared with execution/cancellation, even if ordinary requests
are saturated. Failed or uncertain cleanup closes the session. A sent subscription
creation that times out or is aborted also closes the session to clean up uncertain
ownership; an explicit host refusal or a pre-send validation/admission failure does not.

## Transient call values

`CallValueCodec` is a separate, explicit low-level profile for invocation values:

```typescript
import { CallValueCodec } from "@framework/world-sdk";
const calls = new CallValueCodec(world.schemas, world.scope, {}, 16);
const type = { kind: "stream", value: { kind: "primitive", value: "u64" } } as const;
const bytes = calls.encode(type, 7n);
const decoded = calls.decode(type, bytes);
console.log(decoded.value); // 7n
console.log(decoded.streams); // [{ id: 7n, element: { kind: "primitive", value: "u64" } }]
```

At a `stream<T>` schema node, a nonzero u64 `bigint` encodes a producer-local
handle. Elsewhere, integer values keep their ordinary meaning. Decoding returns
`CallValue { value, streams }`; declarations appear in schema/value traversal order
through records, aliases, lists, tuples, options, results and variants. A nested
`stream<stream<T>>` introduces only its outer handle; a future item introduces its
own handle when decoded against the outer declaration's element schema.

The fourth constructor argument limits declarations on both encoding and decoding
(default 16, clamped to the item bound; zero permits only values without encountered
streams). Invalid counts, zero/overflow/wrong-type handles, malformed CBOR and value
or descriptor bounds fail with typed errors. Ordinary byte/depth/item/array limits
still apply. Element descriptor copies share an additional bounded schema-work budget;
cycles, sparse tuples, unknown named types and invalid reference kinds are rejected
before retaining their declaration. Returned wrapper/declaration arrays and entries
are frozen. Their element descriptors and decoded value containers are detached,
application-owned data. Reference identity uses the supplied scope exactly as with
`ValueCodec`.

This codec enumerates occurrences, including duplicate numeric handles. It does not
register channels or validate invocation-wide uniqueness, producer roles, retired IDs
or session ownership. Those checks belong to stream routing. Encoded handle bits do
not establish authority or make a channel portable. Each decode is independent.

Live dynamic and generated caller/implementation scopes are described below.
Generated stream fields use typed `Stream<T>` handles through the transient call API.
Ordinary `call()` and Node `register()` retain stream-bearing signature/contract rejection;
native stream implementations opt in through `registerStreaming()`.
The ordinary value/component/event codec is separate and continues rejecting live
stream nodes. Use `ValueCodec` for generated ordinary serialization; a `CallValueCodec`
cannot be passed as its replacement.

## Live stream callers

`world.callable(concrete, entity?).start(method, arguments?, options?)` sends a dynamic
stream-bearing invocation and returns `StreamCall` immediately. It requires a method
whose parameter/result schema contains streams, even if an option/list happens to
introduce no actual channels. Request `Capability.Invoke` when connecting; the host
decides admission. Ordinary methods use `call()`.

```typescript
const target = world.callable("test:typescript-streams@1.0.0/worker");
const call = target.start("input", [1n], { deadlineMs: 30000, timeoutMs: 10000 });
const scope = await call.streams();
try {
  const sender = await scope.sender(1n);
  await sender.send(7n);
  await sender.send(11n);
  await sender.close();
  console.log(await call.result); // 18n, from this example's Rust owner.
  console.log(await scope.ended()); // "completed"
} finally { await call.cancel(); }
```

The example assumes the repository's stream fixture is installed and its independent
Rust implementation is registered/Ready. Handles in arguments belong to the caller's
producer namespace. `scope.sender(id)` takes that endpoint; `scope.receiver(id)` takes
an implementation-produced endpoint discovered in a result or received item. They wait
for both schema declaration and server Open, and each endpoint can be claimed once.
The same numeric ID can name one channel in each direction, as in duplex calls.
Duplicate/retired IDs within one producer namespace are rejected for the invocation's
entire lifetime. Every item uses the exact captured schema codec and reference scope.

`call.result` is a Promise of the dynamic result, which may contain a producer handle,
`Named`, `Some`, `Result` or `Variant` as dictated by the schema. `StreamReceiver` is
an async iterator yielding dynamic values; `next()` returns an IteratorResult so a
legitimate null payload stays distinct from EOF. `StreamSender.send(value)` waits for
credit and host acceptance. `close()` sends ordered EOF without needing item credit;
`fail(text)` sends an ordered failure of at most 256 UTF-8 bytes. The receiver drains
accepted items, acknowledges consumed EOF and throws `StreamError` for a producer
failure. `scope.ended()` reports the invocation terminal reason separately from its
method result. A nested channel can continue after its parent reaches EOF.

Receive credit starts at at most eight items and is replenished when an item is pulled.
The driver retains at most that window plus EOF per channel. A stalled consumer blocks
the producer without dropping accepted data. For duplex work, run both directions
concurrently so an intentionally full output window does not prevent input progress.
There is one pending operation per endpoint; concurrent send/close or concurrent reads
reject with BusyError. Dropping a JavaScript handle does not cancel it: close producers,
consume EOF, or explicitly cancel. Breaking async iteration cancels unfinished work.

`call.cancel()`, `scope.cancel()` and endpoint `cancel()` cancel the entire invocation.
Pause permits admitted streams to finish; stop, deadline, cancellation and disconnect
end their scope. Unregister/replacement preserves original-owner completion while new
calls use the current registration. Neither the driver nor the host reroutes/replays
items. A method result can arrive while channels remain open; the stream admission slot,
original host deadline and supplied AbortSignal remain active until scope termination.
Options are captured before I/O. `timeoutMs` bounds the method-result wait (default
10 seconds); `deadlineMs` bounds the whole invocation (default 30 seconds, positive
integer up to 2^31-1 ms). Set both for a long-running input method. A result-wait timeout
or abort cancels the scope and preserves TimeoutError/CancelledError on that wait;
subsequent endpoint work fails with StreamError. Local cancellation reports its local
reason immediately and still requires the authoritative terminal or session cleanup.

SDK policies bound live caller/callee scopes to 32 combined, introduced channels to 16 per scope
(including retired IDs), active channels to 256, stream-item/end requests to eight in
flight independently of ordinary pending requests, and coalesced queued controls to 768.
Credit/finish/cancel traffic uses reserved admission with independently allocated,
monotonically increasing request IDs. Ambiguous sends cancel their scope; failed critical
control or a missing cancellation terminal after five seconds closes the session.
Wire scope/key/role/sequence/credit violations fail closed. Invalid typed item decoding
cancels its invocation. There is no reconnect, stream resume or automatic readiness.

Browsers use the shared dynamic/generated caller APIs and cannot obtain execution
authority. Dynamic calls use Named wrappers and schema types; generated adapters
convert typed models as described below. World-scoped durable content uses the blob API below.

## Finite HTTP invocation bodies

Dynamic/generated Node/browser callers and Node implementations transparently use
HTTP for Invoke/Dispatch arguments and results whose encoded operation bodies exceed
half the negotiated inline message limit. Smaller bodies stay inline. HTTP transports
the entire finite operation body with its normal metadata and schema value bytes.
This preserves IDL types, generated nominal classes, bigint and scoped references.
Finite arguments/results of stream-bearing methods can use HTTP too; individual
stream items retain their existing frame/item limits.

```typescript
const client = await Client.connect(runtimeUrl, credential, {
  httpTransfers: true,         // default; falls back when the server selects the base profile
  maxBulkBytes: 64 * 1024 * 1024,
  maxTransfers: 8,
});
const world = await client.world(1n);
const result = await new schema.worker.Client(world).echo(new Uint8Array(2 * 1024 * 1024));
```

`maxBulkBytes` defaults to 64 MiB, must be at least the configured frame byte limit
and cannot exceed 2 GiB. It bounds encoded finite operation bodies, so allow room
for metadata and value wrappers. `maxTransfers` defaults to eight and accepts 1?256;
active uploads, downloads and best-effort withdrawals share this fail-fast capacity.
Other codec depth/item/array/string bounds still apply. The session's ordinary
`world.codec` and world operations retain their inline bounds; only invocation
encoding/decoding uses the larger captured call budget. Components, queries, schemas,
events and stream-item frames do not gain HTTP transport from this option.

Uploads finish before a client request ID is allocated. A cancelled, timed-out or
unadmitted preparation attempts withdrawal; server expiry bounds unreachable cleanup.
Uploading alone cannot admit application execution. `timeoutMs` covers preparation,
request waiting and result download; `deadlineMs` is the server invocation deadline
starting after preparation/admission. Cancelling an admitted call sends its original
request ID and aborts any active result download. Closing the client aborts HTTP I/O.
No redirect, automatic retry, request replay or reconnect resume occurs.

The HTTP authority comes only from the HTTP session URL (its `http` or `https` authority),
without its path/query. Each request carries the negotiated session credential in a
header; grant credentials stay in Hello. Single-use transfer references are checked
for world, direction, operation, nonzero ID, token size and bounded body length before
HTTP I/O. Downloads verify exact length and SHA-256 before decoding/exposing values.
The host's HTTP routes enforce the same browser Origin allowlist and capability and
session checks. A digest or token alone grants no access. Browser Fetch supplies the
PUT content length from its finite byte body; redirects cannot forward session headers.

A failed HTTP operation raises `HttpError`, whose readonly `status` is the HTTP status
or zero for a transport failure. Diagnostics omit URLs, credentials and response bodies.
Malformed references fail the session; a failed correlated result download rejects
that call. Node dispatch identities/admission slots are reserved on reference receipt,
so later inline dispatches may finish first without rerouting or replay. Cancellation
while a dispatch body downloads prevents handler execution; a failed download/result
upload sends a bounded framework failure when the connection remains available.

These are whole finite values: encoding, hashing, Fetch and decoding can retain
multiple bounded copies. Transfer quotas are not a process-wide memory cap, and this
API does not provide incremental durable blob access. See [the HTTP protocol](http-values.md)
for host quotas, retirement and legacy-owner/caller behavior.

## Durable blobs

`world.blobs` uploads and reads immutable opaque bytes. A `Blob` is a world/session
reference to content; a digest alone grants no read authority. Blob I/O needs the
negotiated HTTP profile and a runtime with durable storage that implements
the sequential upload routes. Older hosts with only the single-body PUT route cannot
accept these incremental uploads. A host without a content store returns 501 after
authentication. Upload requires Write and reads
require Read; these operations do not activate the world or register execution.

```typescript
const content = await world.blobs.upload(sourceChunks(), {
  length: 2n * 1024n * 1024n,
  sha256: expectedDigest, // exactly 32 bytes, computed over the complete content
  signal: controller.signal,
});
for await (const chunk of world.blobs.read(content)) {
  // Each Uint8Array contains at most 64 KiB.
  consume(chunk);
}
const range = await world.blobs.readRange(content, 65530n, 20);
console.log(range.offset, range.total, range.data);
```

`upload` consumes an async Uint8Array iterable once, accepting chunks at most 64 KiB.
It snapshots each chunk, incrementally hashes it and waits for its HTTP acknowledgement
before requesting another chunk. Declared length and SHA-256 must match before the
finish request; the host independently validates them before atomic publication.
Empty chunks do not produce requests and yield to cancellation/deadlines. Producer
errors, invalid chunks, aborts, timeouts and disconnect prevent further production and
attempt staging withdrawal. Iterator return is requested on early exit; an application
producer that ignores cancellation may keep its own work alive. No upload resumes,
automatic retries or reconnect reconstruction are provided.

`uploadBytes(data, options?)` is a convenience for bytes already in memory. It computes
the digest locally and feeds bounded chunks to the same upload path. Keep its input
stable until completion. The upload timeout covers staging/network/producer waiting;
the convenience's initial synchronous hashing precedes that timeout. `maxBlobBytes`
in ClientOptions defaults to `16n * 1024n ** 3n`, accepts a u64 bigint including zero,
and limits both declared uploads and reported read sizes. Host disk/content limits
may be smaller. Blob lengths/offsets/totals use bigint; range lengths are numbers in
1?65,536, with a default of 65,536. Blob requests share maxTransfers admission with
finite invocation HTTP I/O. Numeric defaults are replaceable SDK policies.

`readRange(blob, offset, length?, options?)` returns `BlobRange { data, offset, total }`
with exact clamped EOF range, digest-context and response-length checks. A partial
range cannot verify the whole content digest. `read(blob, options?)` requests successive
64 KiB ranges without prefetch, checks immutable total length and incrementally hashes
bytes before yielding them. **Only full iteration through EOF verifies SHA-256.**
Previously yielded bytes are provisional until that succeeds; breaking iteration skips
full verification and requests no further ranges. Empty content is verified using an
empty normal GET after its range is rejected. Each range gets its own request timeout;
the same optional signal can cancel the entire read. Active body readers are cancelled
on abort/timeout/disconnect. HTTP and protocol failures retain their typed errors.

References from another world/session and historical opaque keys that are not 32 bytes
are rejected locally. A fresh session can explicitly rebind a known digest to its own
world, but the host still requires an existing content grant. Uploading the actual
bytes grants that world access; writing a fabricated key into a component does not.
Store the returned reference in persistent world data to retain content beyond the
host's staging grace period. A reference held only in application memory or in a call
is not a permanent root. See [blob storage and HTTP rules](blobs.md) for collection,
world sharing, quota and uncertain interrupted-finish outcomes.

The browser and Node implementation uses the same finite-chunk HTTP upload routes,
with session authentication, Origin checks, no redirects and sanitized HttpError
statuses. Incremental SHA-256 uses a bounded block state because Web Crypto provides
only whole-buffer hashing; conformance compares it against independent Web Crypto
vectors over padding boundaries and long irregular chunks. The upload/read pipeline
retains bounded chunks rather than buffering the complete object.

## Generated stream calls and implementations

Generated stream methods preserve their schema method names and return a call
object. Construct an outbound `Stream<T>` with a nonzero producer-local u64 ID;
construction grants no authority until that handle is introduced by an admitted call,
result or stream item. The element type is invariant in installed declarations.

```typescript
import { Stream } from "@framework/world-sdk";
const call = new schema.worker.Client(world).input(new Stream<bigint>(1n));
const scope = await call.streams();
const sender = await scope.sender(new Stream<bigint>(1n));
await sender.send(7n);
await sender.close();
console.log(await call.result);
console.log(await scope.ended());
```

A generated output method's `call.result` contains `Stream<T>` (possibly inside
nominal models or containers). Pass that handle to `scope.receiver(handle)`; async
iteration yields generated nominal models and scoped references. Nested stream
items introduce further typed handles on the same invocation scope. Senders reject
foreign generated-module models and invalid world references before transport.
The wrapper uses the dynamic transport's credit window, limits and terminal rules.
Breaking receiver iteration cancels its invocation; it does not drain or replay it.

Node's `registerStreaming(world, schema.worker.CONTRACT, implementation)` validates
the exact stateless generated `Implementation` object. A stream-bearing method's
context has a required typed `streams` scope; ordinary members retain `CallContext`.
Arguments, results and stream items convert through the captured generated binding
table, including linked/inherited contracts and nested aliases, options/results and
variants. Return introduced output handles before awaiting their senders, and observe
all detached producer work. No-return implementations return `void`; dynamic routing
still uses the empty tuple. Cancellation signals and scope lifetime survive replies.
The generated module imports only the shared entry point; execution registration
remains Node-only and server capability checks continue to enforce that boundary.

## Native stream implementations

`registerStreaming(world, concreteId, handler, options?)` from
`@framework/world-sdk/node` explicitly opts a dynamic native handler into stream-bearing
methods. It uses checked registration and the same ownership, immutable handler,
unregistration and explicit readiness rules as `register()`. It accepts a concrete ID;
generated executable contracts still support ordinary methods only.

The handler receives `StreamCallContext`, which extends `CallContext` with
`streams: StreamScope | undefined`. Ordinary methods have no scope. A stream-bearing
method has a scope even when its arguments/result contain no actual handles. Arguments
and results use the transient dynamic mapping. `context.codec` remains an ordinary
`ValueCodec` with the invocation's captured schemas and world reference scope.

```typescript
import { registerStreaming } from "@framework/world-sdk/node";

const registration = await registerStreaming(world, concreteId, async (context, method, args) => {
  if (method !== "input" || !context.streams) throw new Error("unsupported method");
  let total = 0n;
  for await (const item of await context.streams.receiver(args[0] as bigint)) {
    total += item as bigint;
  }
  return total;
});
```

This example expects an `input(stream<u64>) -> u64` method. For an output method,
return the nonzero handle first and run the producer concurrently: the host opens the
result channel only after accepting the method result. Observe errors from that
background task and end or cancel unfinished work. Awaiting a result sender before
returning its handle would block progress. Duplex methods must also run both directions
concurrently. Nested and self calls may use the same connection.

On the implementation side, `scope.receiver(id)` claims caller-produced channels and
`scope.sender(id)` claims implementation-produced channels. The numeric namespaces
remain independent. Results may finish before the scope: `context.signal` remains live
until cancellation/termination, and admitted work retains its original handler after
unregistration. Non-completed termination aborts that signal; successful completion
does not. Stop, deadline and caller cancellation still require cooperative application
cleanup. The driver acknowledges host cancellation even after a method has returned.

Callee `scope.cancel()` requires an open channel; before any channel opens, reject the
handler to fail the invocation. Malformed scope/dispatch ownership fails closed before
application execution. Native dispatch slots remain occupied until both the handler
and its stream scope finish. A bounded tail of 64 retired stream dispatches fences late
cancellation acknowledgements, and an orphan callee scope closes the session after five
seconds without its dispatch. These are SDK resource policies.

## Typed application events

`world.callable(concrete, entity?).event(name, contract?)` selects a dynamic event
source. The default contract is the concrete itself; an explicit contract must be
one of its inherited interfaces. A behaviour requires a same-world entity, while a
service has no entity. Abstract interfaces and systems cannot serve as concrete sources.
Both exact package fingerprints and the selected event payload schema are captured.

Generated declarations expose `Events.Changed`, for example, as an `EventBinding<T>`.
Inherited events, including diamonds, are available through the derived declaration's
`Events` namespace as well as the original interface. `.source(world, concrete, entity?)`
selects one instance through that helper's contract view and verifies the generated
package/dependency graph before I/O. It returns an `EventSource<T>` whose
`.subscribe(options?)` preserves nominal payload classes and reference scope:

```typescript
const changed = events.base.Events.Changed.source(world, events.node_emitter.TYPE_ID);
const feed = await changed.subscribe();
try {
  for await (const event of feed) {
    console.log(event.sequence, event.payload.value, event.payload.owner);
  }
} finally { await feed.close(); }
```

Here `events` is generated from the repository's `test:typescript-events@1.0.0`
fixture; applications use their own installed schemas. Dynamic sources use the common
codec's value representation, including `Named` wrappers. Generated sources convert
through their exact local binding table. Copied modules retain their own nominal classes.

Native owners import `publish` from the same package's Node-only entry:

```typescript
import { publish } from "@framework/world-sdk/node";
await publish(changed, new events.reading.Reading({
  value: 9007199254740993n, owner: world.entity(1n),
}));
```

That `world` must belong to the current registered implementation owner. Publication
does not create the instance, register execution or acknowledge readiness: the owner
must already have done those steps, and the world must be Running with that owner
Ready for the current generation. Pause/stop, failed/pending readiness, unregistration
and old ownership after replacement reject publication. Execute alone is insufficient.
Browsers can subscribe with Read; publication is absent from the shared entry and
the server independently denies browser execution/publication.

Event feeds share admission, bounded queues, one waiting reader, coalesced cancellation
and the acknowledgement fence with state subscriptions. Each item is `{ sequence,
payload }`; `current` stays null because events have no initial or retained state
snapshot. Identical accepted payloads advance sequence independently. Subscriptions
can start while an instance is inactive/unavailable, survive owner changes, and follow
the same address if an instance is removed and restored. A new subscription requires
an existing instance. State/availability notifications never manufacture events.

Delivery is live-only and never retried or replayed. A slow local consumer loses queued
events and receives `ObservationEnded("event_gap", "local_overflow")`; a server gap
uses `slow_consumer` or `observation_limit`. Missed events are unrecoverable; a new feed
receives future events only. Disconnect loses continuity and invalidates the feed.
The host enforces its event payload limit (default 16 KiB). The SDK also caps encoded
payloads at 256 KiB and half the inline frame limit, with ordinary codec bounds and
no stream values. A publication acknowledgement confirms in-memory validation/routing,
not subscriber processing. Local timeout/abort does not undo an accepted publication.

## Structural queries and relationships

`world.query(plan, options?)` reads one consistent finite result. Plans use plain
objects and readonly arrays; the SDK validates their structure, declaration kinds,
world contexts and bounded work, then snapshots the input before sending it.
Projection columns are installed component IDs. Results contain exact echoed column
identities/fingerprints and unique ascending entity rows. Each row has one optional
dynamic component value per projection column, in request order; a missing component
is `null`. Duplicate projection columns are allowed and decoded independently.

```typescript
import { Presence } from "@framework/world-sdk";

const counter = "test:sdk@1.0.0/counter";
const result = await world.query({
  filter: { all: [Presence.component(counter)] },
  project: [counter],
});
for (const row of result.rows) console.log(row.entity.id, row.components[0]);
```

Filters combine `all`, `any` and `none` lists of `Presence.component(id)`,
`Presence.behaviour(id)` and `Presence.interface(id)` predicates. Interface presence
matches an attached concrete behaviour through inherited interfaces, independently
of its execution availability. Predicates require installed declarations of the
matching kind. Empty predicate lists add no condition. All filter groups and related
conditions must match. `entities` restricts roots to references from this world;
omitted/null is unrestricted, while an empty list selects no roots. Repeated or
nonexistent entity addresses add no duplicate rows.

Directed, payload-free relationship tuples have idempotent mutation APIs:

```typescript
// This assumes the host installed test:typescript-world@1.0.0/parent.
const parent = "test:typescript-world@1.0.0/parent";
const changed = await world.addRelationship(source, parent, target);
const edges = await world.relationships(); // { source, typeId, target }[]
await world.removeRelationship(source, parent, target);

const related = await world.query({
  related: [{
    path: [{ typeId: parent }, { typeId: parent, incoming: true }],
    target: { all: [Presence.component(counter)] },
  }],
  project: [counter],
});
```

Each nonempty path follows its steps in order from a root and requires at least one
endpoint matching its target filter. A step defaults to outgoing; `incoming: true`
reverses it. Cycles, self-edges and multiple paths are valid; each matching root
appears once. Multiple `related` entries are ANDed. Mutation replies report whether
the tuple changed; enumeration returns unique edges with world-scoped endpoints.
Deleting an entity atomically removes its incident edges. Queries/enumeration need
Read, relationship mutations need Write, and the host enforces these capabilities.

There is no pagination or retained server cursor. Host limits (currently 128 query
rows, 128 columns, 1024 predicates/restricted addresses and 32 total path steps by
default) fail with `RemoteError.code === "result_limit"`. Relationship enumeration
also fails when it exceeds the host row limit. Narrow the request after failure;
the SDK exposes no partial result. Client codec/plan bounds and inline frame limits
also apply. Result containers and metadata are frozen; decoded component records
and their nested containers are detached, application-owned values. Query results
carry no mutation revision; read the component before a conditional update. Use
generated `Value.fromDynamic(cell, world.codec)` for a typed value after checking
the cell is present, or project a generated component class directly for typed cells.
Live queries also support the subscription API described above.

The session validates the complete correlated query/relationship response before
releasing admission, including late replies to cancelled/timed-out requests. Wrong
echoed columns, duplicate/unordered roots, malformed component cells and duplicate
or invalid relationship tuples close the session with `ProtocolError`.

## Metadata pages

Use `world.browse({ kind: "entity", search: "12", limit: 100 })` to read a
bounded current page. Pass its `next` key as `after` on the next request, including
when a filtered page happens to be empty. A null continuation means the range is
exhausted. Kinds `behaviour`, `service`, `system`, `component` and `report` browse
the corresponding metadata. Components require an entity; behaviours can
optionally restrict to one entity.

```typescript
const request = { kind: "component", entity } as const;
const feed = await world.subscribeBrowse(request);
try {
  console.log(feed.current?.rows.map(row => row.typeId));
  for await (const change of feed) {
    console.log(change.snapshot.exists, change.snapshot.rows);
    break;
  }
} finally {
  await feed.close();
}
```

Pages carry identities and availability/report status without component values.
Each page is current at its read or notification. Start over to include insertions
behind the cursor. An absent selected entity has `exists: false`. Browse requests
accept the ordinary timeout and abort options. Active observations use standard
sequence and cancellation fences. See [the wire contract](protocol.md#bounded-metadata-browsing).

## Persistent declarations, lifecycle and diagnostics

`attachBehaviour(entity, concreteId)` creates a persistent behaviour attachment;
`declareService(concreteId)` and `declareSystem(concreteId)` create persistent
singleton declarations. Repeating creation is idempotent. `detachBehaviour`,
`removeService` and `removeSystem` return whether the declaration was removed.
All require Write and installed declarations of the matching concrete kind.
Cross-world/session entity references are rejected before sending. Declarations
survive their creator disconnecting. Removing a declaration referenced by an active
implementation registration fails with `RemoteError.code === "in_use"`; the owner
must unregister first. Deleting an entity removes its attachments.

Lifecycle inspection needs Read; start/resume, pause and stop need a negotiated
Lifecycle capability. The default connection requests Read/Write, so request
`Capability.Lifecycle` explicitly when authorized to control a world. The host
decides grants for both native and browser credentials.

```typescript
import { LifecycleAction, WorldState } from "@framework/world-sdk";

// world belongs to a session granted Read, Write and Lifecycle.
const entity = await world.createEntity();
await world.attachBehaviour(entity, "test:typescript-world@1.0.0/marker");
await world.declareService("test:typescript-world@1.0.0/singleton");
await world.declareSystem("test:typescript-world@1.0.0/processing");

const before = await world.lifecycle(); // Inspect is the default action.
const running = await world.lifecycle(LifecycleAction.Start);
console.log(running.state === WorldState.Running, running.generation); // bigint
await world.lifecycle(LifecycleAction.Pause);
const snapshot = await world.instances(entity);
console.log(snapshot.behaviours, snapshot.services, snapshot.systems, snapshot.reports);
await world.lifecycle(LifecycleAction.Stop);
```

`LifecycleStatus` contains this world's `scope`, numeric `WorldState` and lossless
bigint `generation`. The host changes generation for a changed target; repeating
the same target preserves generation. Start acts immediately, pause blocks new
execution admissions, and stop returns the target to Inactive while requesting
cooperative cancellation. Declarations remain present and world state stays editable.
Availability tracks implementation registration; reports convey cooperative
lifecycle status. Neither is a guarantee about external device state.

`instances(entity?, options?)` returns a finite detached `Instances` snapshot with
this world's scope. The optional entity restricts behaviour rows; services, systems
and reports remain world-wide. Behaviour rows contain a world-scoped `Behaviour`
address and `Availability.Unavailable` or `Availability.Available`. Singleton rows
contain `scope`, exact `typeId` and availability. Reports contain `PluginState.Pending`,
`Ready` or `Failed` and a message. Pending/Ready messages are empty; Failed messages
are bounded to 4096 UTF-8 bytes. Reports carry no public provider identity and can
contain identical entries for different execution connections. A lifecycle change
resets cooperative reports to Pending while preserving execution registrations.

All snapshot containers and rows are frozen. Replies require valid declaration
kinds, availability/status values, unique instance addresses and the selected
behaviour context; malformed or oversized diagnostic messages close the session
with `ProtocolError`. Host scan/row limits return `result_limit` without partial
results. These methods accept the usual final request options; pass `undefined`
as the entity to inspect all behaviours with options. Lifecycle replies and late
diagnostic replies are validated before releasing request admission. Lifecycle
broadcasts are accepted and validated; `observeLifecycle()` exposes future targets. Native
implementation readiness reporting is available from the Node entry point below.

## Schema installation, sources and refresh

`installSchemas(sources, options?)` sends 1..16 IDL source strings to the Rust runtime
compiler, including the complete exact dependency set. Request
`Capability.InstallSchema` explicitly alongside Read/Write when authorized; installation
requires that negotiated host grant. Browsers can install schemas when granted the
capability. Read grants allow reflection refresh and source retrieval.

```typescript
// world belongs to a session granted Read, Write and InstallSchema.
await world.installSchemas([
  "package example:state@1.0.0; component counter { value: u64 }",
]);
const schemas = await world.refreshSchemas();
const entity = await world.createEntity();
await world.setComponent(entity, "example:state@1.0.0/counter", { value: 42n });
const sources = await world.schemaSources();
console.log(schemas.packages, sources.map(row => row.packageId));
```

The host compiles and installs the supplied set atomically. Identical packages are
idempotent; conflicting existing fingerprints fail with `schema_conflict`, and bad
syntax/missing exact dependencies fail with `schema_error`. An installation reply
acknowledges in-memory installation. It leaves the local reflection view unchanged;
refresh explicitly before using new declarations. Other sessions/worlds keep their
own views. A cancelled/timed-out sent installation can still apply and is never replayed.

`refreshSchemas(options?)` loads and verifies complete canonical reflection and
dependencies, then publishes `world.schemas` and `world.codec` together. Existing
package contracts must remain present with identical fingerprints. The `World`
object, reference scope and valid revision handles are preserved. Previously retained
schemas/codecs remain immutable snapshots; in-flight reads, queries and diagnostics
decode against the codec captured when requested. A concurrent older refresh cannot
overwrite a newer completed refresh; its successful return uses the published view.
Failed verification preserves the last verified view and reports `ValueError`.
Malformed wire replies report `ProtocolError` and close the session.

Verification runs asynchronously while the socket continues reading. Its request
admission slot and deadline remain active until verification completes. A deadline,
AbortSignal or disconnect ends the caller's wait and prevents metadata publication.
An abandoned response is still validated before its admission slot is released.
Duplicate replies during verification are protocol failures. Initial `client.world`
reflection loading uses the same bounded verification path.

`schemaSources(options?)` returns frozen `{ packageId, fingerprint, source }` records.
The Rust compiler produces comment-free IDL text. The SDK checks bounded row shape,
package identity/fingerprint syntax, uniqueness, UTF-8 and correlation with packages
already known to this view. The response may include packages installed since the
last refresh. The SDK does not parse IDL or prove that returned source text compiles
to the advertised fingerprint; compile the complete returned set with the Rust CLI
for that check or for code generation. Source text is compiler input, separate from
verified canonical reflection. The acceptance suite recompiles fetched sources and
compares every fingerprint in both Node and browser runs.

Install inputs and source/reflection outputs use the inline byte/string/work limits.
No filesystem is read by installation, no package is loaded from canonical JSON as
trusted compiler input, and no new persistent instances or execution registrations
are created by installing schemas.

## Generated values

Generate a TypeScript module from the complete explicit dependency set:

```sh
cargo run -p framework-schema -- generate-typescript apps/runtime/src/tests/fixtures/encoding/values.framework --output bindings.ts
```

Compile the generated ESM with TypeScript targeting ES2022 (for example, NodeNext
modules). Its import of `@framework/world-sdk` must resolve to the installed package
or a browser import map/bundler alias. The module uses top-level await to verify its
embedded canonical contracts with Web Crypto, then exports a ready `SCHEMAS` view.
It contains no source comments, implementation code or runtime credentials. Output
is deterministic LF text; invalid input/missing dependencies fail before replacing
an existing output, and input-file overwrite is rejected.

```typescript
import { Scope, ValueCodec } from "@framework/world-sdk";
import { SCHEMAS, t_e_v1_0_0 as schema } from "./bindings.js";

const codec = new ValueCodec(SCHEMAS, new Scope(1n));
const pair = new schema.pair.Pair({ z: 7, a: "ok" });
const decoded = schema.pair.Pair.decode(codec, pair.encode(codec));
console.log(decoded.a); // "ok"

const count = new schema.count.Count({ value: 7n });
const restored = schema.count.Count.fromDynamic(count.toDynamic(), codec);
const ordered = new schema.ordered.Value({ z: 7, a: "ok" });
console.log(ordered.toDynamic()); // { z: 7, a: "ok" }
```

Each package has a versioned snake_case namespace and each declaration has a nested
namespace with `TYPE_ID`/`PACKAGE_FINGERPRINT`. Named values use PascalCase classes;
components expose a `Value` class. Record/component fields use lowerCamelCase and
constructors take one exact field object (`{}` for empty values). Missing/extra
fields produce `ValueError`. Outer instances are frozen; referenced containers are
application-owned and are not deeply frozen. Constructors do not validate scalar
ranges or world context until `encode`, `decode` or `fromDynamic(value, codec)`.
These codec helpers check exact package/dependency fingerprints before conversion.
`fromDynamic` validates the dynamic value with the supplied codec before returning
a typed instance; `toDynamic` performs bounded structural conversion.

Aliases and enums have a typed `value` field. Flags use a readonly set of literal
case names. Variants also use a `value` field, containing a discriminated union:
`{ case: "empty", value: null }` or `{ case: "number", value: 256 }`, for example.
Type checking correlates tags and payloads, and private declared brands distinguish
otherwise identical generated classes. Named types retain their dynamic `Named`
wrapper; component values convert to plain field objects. Nested generated values
convert through options/results/lists/tuples and aliases using the common codec.
Public constructors from another generated copy are distinct; wire bytes can still
interoperate when exact fingerprints agree.

Keyword declaration namespaces append `_` (`class` becomes `class_`). Names that
collide with binding metadata or methods receive deterministic suffixes; natural
names are reserved before suffix allocation. For example, fields `encode` and
`encode2` become `encode3` and `encode2`, preserving the existing `encode` method.
Package namespace collisions and coexisting versions are resolved the same way.
`Value` is reserved for component classes, so an interface alias named `value`
receives a suffix. Builtin names such as `Uint8Array` remain valid schema class names
because generated code qualifies SDK types/helpers explicitly.

Stream-bearing declarations use `Stream<T>` at stream positions. Their ordinary
codec helpers reject the entire stream-bearing schema, including an empty container
with no handles. Use these classes through generated stream calls.
Concrete executable namespaces export stateless `Implementation` contracts and a
verified `CONTRACT`; behaviours/services also export callable `Client` classes.
Generated Events metadata supports the event API above. The SDK's
`Bindings` table registers value conversions locally; it does not register execution
or create persistent instances.

## Generated online component and projection adapters

Regenerate bindings to use component `Value` classes derived from `ComponentBinding`.
Named records/aliases/enums remain ordinary `ValueBinding` classes. For an example
using the repository's counter schema:

```sh
cargo run -p framework-schema -- generate-typescript sdks/rust/tests/fixtures/sdk.framework --output bindings.ts
```

```typescript
import { test_sdk_v1_0_0 as schema } from "./bindings.js";

// world is an authenticated view with the exact generated packages installed.
const entity = await world.createEntity();
const Counter = schema.counter.Value;
const before = await Counter.get(world, entity); // ComponentSnapshot<Counter>
await new Counter({ value: 9007199254740993n }).set(world, entity, before.revision);
const after = await world.getComponent(entity, Counter);
console.log(after.value?.value); // bigint | undefined
await world.setComponent(entity, Counter, new Counter({ value: 7n }), after.revision);

const result = await world.query({
  filter: { entities: [entity] },
  project: [Counter, schema.references.Value, schema.counter.TYPE_ID],
});
const [typed, references, dynamic] = result.rows[0]!.components;
console.log(typed?.value, references?.owner, dynamic); // typed classes, then a dynamic record

const single = await Counter.query(world, { filter: { entities: [entity] } });
const fresh = await Counter.get(world, entity);
await Counter.remove(world, entity, fresh.revision);
```

Inherited static `get`, `remove` and `query` preserve each generated component's
concrete type; instance `set` accepts its typed fields. They use the same World APIs,
request options and revision/context rules as dynamic operations. Generated classes
also work directly in `getComponent`, `setComponent` and `removeComponent`. Typed
writes require an instance of the requested class, including at runtime; copied
modules can read/write through their own classes with identical exact contracts.
Named value classes and unregistered lookalike adapters are rejected as component
arguments. Classes from a different module remain distinct nominal TypeScript types.

Projection arrays accept component IDs and generated component classes together.
Inline arrays infer ordered readonly tuples, including each class's concrete type
and optional `null` cells. IDs produce dynamic records. A widened array/Query
annotation gives the corresponding union of possible cell types. Duplicate columns
are decoded independently using their own module's class table. Query result
containers and generated values are frozen; nested containers remain application-owned.
Component-specific `query` fixes one projection column and adds no presence condition;
use an explicit presence filter when only present components should match.

Every generated column/read/write/removal checks exact owning-package and dependency
fingerprints before I/O, even for an absent component or a query selecting no rows.
Results decode against the request's captured codec and class table, so later
reflection refresh cannot broaden an in-flight value's reference context. Dynamic
and generated operations share the ordinary codec and wire protocol. Regenerating
does not install schemas, create instances or register execution.

Component fields also reserve the inherited instance `set` method. With natural
`set2` already present, field `set` becomes `set3`; static `get`/`query`/`remove`
do not conflict with instance fields of those names. This is a replaceable naming
policy; wire field identities are unchanged.

## Ordinary invocation and Node implementations

Generate a complete linked schema set as usual. For example, an installed package
`example:plugin@1.0.0` could declare `service worker { add: func(left: u64, right: u64)
-> u64; }`. Its generated namespace supplies `worker.Client`, `worker.Implementation`
and `worker.CONTRACT`.

```typescript
import { Client, Capability, LifecycleAction } from "@framework/world-sdk";
import { register, ready } from "@framework/world-sdk/node";
import { example_plugin_v1_0_0 as schema } from "./bindings.js";

const client = await Client.connect(runtimeUrl, credential, {
  capabilities: [Capability.Read, Capability.Write, Capability.Execute,
    Capability.Lifecycle, Capability.Invoke],
});
const world = await client.world(client.worldHandles[0]!);
await world.declareService(schema.worker.TYPE_ID);
const registration = await register(world, schema.worker.CONTRACT, {
  add: (_context, left, right) => left + right,
});
try {
  await world.lifecycle(LifecycleAction.Start);
  await ready(world);
  console.log(await new schema.worker.Client(world).add(2n, 3n)); // 5n
} finally {
  await registration.unregister();
  client.close();
}
```

Browsers import the shared root and generated module to invoke the same service;
they request Invoke and remain subject to the host grant. The `./node` export uses
the Node module condition and a Node builtin, so browser loaders cannot load it.
The host still enforces Execute independently of SDK exports: browser credentials
and any Origin-bearing connection cannot register or report readiness, even with raw
frames/native credentials. Invoke is separate from Execute.

Generated clients expose inherited functions with typed positional arguments and
typed ordinary results, converting nominal models through their local binding table.
No-return functions use `void` in typed implementations/clients; dynamic calls use
the empty tuple `[]`. IDL `Result` values remain ordinary values; framework failures
reject with `RemoteError`. For example, an implementation returning
`result<u64,string>` can return `new Result<bigint,string>(false, "domain")`.
Function names that collide with `constructor` or Promise's `then` get deterministic
suffixes, preserving natural suffixed names. Stream-bearing methods return a
`GeneratedStreamCall<T>` immediately, with a separate typed `result` promise and
`streams()` admission promise. Stream discovery follows named aliases, records,
variants and containers, including empty containers with no actual handles.

Dynamic callers use `world.callable(concreteId, entity?).call(method, arguments?,
options?)`. A behaviour requires an entity from this world/session; a service has
no entity argument. Interfaces and systems are not invocation targets. Both paths
use exact concrete fingerprints, parameter/result codecs and a captured world context.
Invocation requires a declared instance, running world, ready current owner and
available host capacity. No interface provider selection or automatic replay occurs.

Node `register(world, concreteId, handler, options?)` also supports a dynamic handler
`(context, method, arguments) => valueOrPromise`. The generated overload accepts a
`CONTRACT` and an exact plain object of method functions. It verifies package/dependency
fingerprints and snapshots those functions. Generated methods have `this: void`;
execution receives context explicitly. `CallContext` contains `world`, captured
`codec`, optional behaviour `entity`, concrete identity, `signal` and `deadlineMs`.
Return values are validated before sending; exceptions/invalid values produce a
bounded generic `implementation_error`, without forwarding arbitrary exception text.

Registration uses RegisterChecked and has no unchecked fallback. It never installs
schemas or creates persistent instances; declare services/systems separately.
`Registration.active`/`status` expose local ownership and the returned lifecycle
snapshot. `unregister()` blocks new calls while admitted calls retain their original
immutable handler. Replacement requires a fresh session in this SDK, including after
unregistering, so a late dispatch cannot bind to a different handler. A lost/ambiguous
registration or unregistration completion closes the connection to release ownership.
Definite server registration refusals leave the session usable. Closing releases all
registrations and requests cancellation of active handlers. Nothing restores ownership
or readiness automatically on reconnect. System registration supplies ownership only;
plugins still own scheduling.

`ready(world, options?)` inspects the current generation and reports Ready.
`reportLifecycle(world, lifecycleStatus, PluginState, message?, options?)` reports a
specific scoped generation, with the same message bounds as diagnostics. A concurrent
lifecycle change can return `stale_lifecycle`; the application must inspect and decide
again. Lifecycle changes reset readiness, and this SDK does not automatically acknowledge
new targets. Readiness reports express cooperative status independently of availability.

`InvokeOptions` adds `deadlineMs` (positive u32, default 30000) for the host's deadline.
The existing `timeoutMs` is the local wait limit (default 10000), and `signal` cancels
the wait. Local timeout/abort sends a correlated CancelCall using reserved admission;
already-sent calls retain their ordinary slot until reply/disconnect. Host stop,
deadline, caller disconnect and explicit cancellation reach the owner's cooperative
AbortSignal. Pause permits existing work to finish. Cancellation cannot undo earlier
effects; late results acknowledge completion but cannot revive a retired caller wait.

Application handlers run outside socket reading and can await nested/self calls.
Admission fails immediately when ordinary slots are full. The native driver bounds
its immutable registration table to 64 entries per session and active dispatches to
32; eight request slots are reserved for execution/cancellation controls. Control
overflow, malformed dispatch/cancellation or an undeliverable completion closes the
session. Oversized ordinary results fail the call when a bounded error fits. These
are replaceable SDK resource policies. `register()` rejects contracts containing
stream-bearing methods; use `registerStreaming(world, CONTRACT, implementation)`
for generated stream contracts, or the dynamic overload described above.
Finite invocation bodies use the HTTP transport described below.

## Reflection and value encoding

Create a linked compiler bundle with the complete dependency set:

```sh
cargo run -p framework-schema -- link apps/runtime/src/tests/fixtures/encoding/values.framework --output schemas.json
```

Load the parsed bundle in either environment:

```typescript
import { Schemas, Scope, ValueCodec, Named, Some } from "@framework/world-sdk";

// bundle is parsed JSON from the compiler's link command.
const schemas = await Schemas.fromBundle(bundle);
const codec = new ValueCodec(schemas, new Scope(1n));
const encoded = codec.encode({ kind: "primitive", value: "u64" }, 18446744073709551615n);
const decoded = codec.decode({ kind: "primitive", value: "u64" }, encoded);
console.log(decoded); // 18446744073709551615n

const count = new Named("t:e@1.0.0/count", 7n);
codec.encode({ kind: "named", value: count.typeId }, count);
codec.encode({ kind: "option", value: { kind: "option", value: { kind: "primitive", value: "string" } } }, new Some(null));

const component = codec.encodeComponent("t:e@1.0.0/ordered", { a: "ok", z: 7 });
console.log(codec.decodeComponent("t:e@1.0.0/ordered", component));
```

`Schemas.fromRows` accepts `[packageId, fingerprint, canonicalBytes]` tuples matching
the existing protocol reflection rows. Both factories snapshot bytes before their
first digest await and verify domain-separated SHA-256 fingerprints. Row bytes must
be compact canonical JSON with sorted object keys; duplicate JSON keys, unknown
shapes, invalid exact package identities, missing/conflicting dependencies, invalid
reference targets and cyclic package/inheritance/value graphs are rejected. Components
and event payloads cannot conceal streams through aliases or other nested value types.
Schema metadata is bounded during serialization and validation; this loader does not
replace the Rust compiler's source-language validation or authorize world access.
Web Crypto requires a secure browser context (HTTPS or loopback).

`packages`, `declaration(id)`, `definition(id)` and `component(id)` return detached
metadata. `fingerprint(identity)` selects its exact package, and `implements` follows
the validated inheritance graph. Coexisting exact versions remain distinct; no nearby
version is selected. Changing returned metadata never changes the codec's schema view.

## JavaScript mappings

| Schema value | Dynamic JavaScript value |
| --- | --- |
| `u8/u16/u32`, `s8/s16/s32` | Integral `number`, validated against the declared width |
| `u64`, `s64` | `bigint`, including small values such as `1n`; `number` is rejected |
| `f32/f64` | `number`, encoded at the schema's exact width; negative zero and infinities survive, NaNs use canonical bits |
| `bool`, `char`, `string` | `boolean` / `string`; char is one Unicode scalar |
| `list<u8>` | `Uint8Array`; a `number[]` input normalizes to packed bytes |
| Other lists and tuples | Arrays; empty tuple is `[]` |
| Records/components | Exact field-name objects, encoded in schema field order |
| Named records/aliases/enums/flags/variants | `new Named(exactTypeId, value)` preserves the nominal wrapper |
| Enum / flags / variant body | Case string / `Set<string>` / `new Variant(caseName, payload)` |
| Option | `null` for none, `new Some(value)` for some, including `new Some(null)` |
| Result | `new Result(ok, payload)`; absent unit payload is `null`, explicit tuple-unit payload is `[]` |
| Entity/blob reference | `new Entity(scope, id)` / `new Blob(scope, keyBytes)` |
| Concrete callable reference | `new Behaviour(entity, typeId)` / `new Service(scope, typeId)` |

A `Scope` is an identity context, not a portable identifier. Separate scopes with
the same numeric world handle reject each other's references. Entity IDs are nonzero
u64 bigints, and callable references must identify concrete types implementing the
declared contract. Constructing a reference creates no persistent entity, registration
or blob grant. Blob keys are copied on construction/access, and decoded byte strings
are detached even when the input is a Node Buffer. Durable blob I/O uses the world-scoped API above.

The ordinary value codec rejects live streams. Stream handles use the separate
transient call boundary described above. Ordinary values are finite and may
allocate a full intermediate tree and byte buffer. This is not an incremental I/O API.

## Bounds and errors

Defaults match the existing ordinary codec profile: 1 MiB bytes, depth 32, 32,768
items, arrays of at most 4,096 entries and UTF-8 strings of at most 256 KiB. Pass
limits as the third `ValueCodec` argument or the second schema factory argument.
Depth is capped at 64; the configurable byte ceiling is 2 GiB. Packed bytes are
bounded by the byte limit rather than the ordinary array-element limit. Reflection
also bounds total bytes across the complete package set and validation work.

`ProtocolError` reports malformed/unsupported/oversized CBOR. `ValueError` reports
schema, value and context failures; both extend `FrameworkError`. Errors contain
bounded diagnostics, rather than raw values or schema payloads. Integers never pass
through a lossy Number conversion before their declared range is checked.

## Reproducible acceptance

```sh
cd sdks/typescript
npm ci
npx playwright install chromium
npm test
```

The runner compiles fresh Rust reflection (including linked packages), packs and
installs the npm distribution in an isolated consumer, then runs the same 58 shared
vectors and malformed-input/context/limit checks in Node and a real headless browser.
It checks exact versions, nominal wrappers, nested options/results, float widths,
Unicode, reference isolation, metadata integrity/dependencies/cycles, mutable-input
snapshots and detached byte/metadata outputs. Node adds Buffer-specific copy checks.
Select an installed Edge/Chrome with `FRAMEWORK_BROWSER_CHANNEL=msedge` or `chrome`.
CI runs Node 22/24 and Chromium on Windows/Linux.

A standalone `framework-runtime` executable with independent native, browser and
read-only grants tests real authenticated sessions and entity/component writes in
Node and browsers. The runner builds the executable and launches it as a separate
process; see [SDK integration](sdk-integration.md) for the setup. The
Rust SDK independently verifies both clients' u64 maximum writes. Acceptance covers
concurrent reflection scope identity, absent/present revision conflicts, read-only
denial, local cross-world/session/revision rejection and disconnect/reconnect contexts.
Raw registration/unregistration/lifecycle-report/event-publication attempts verify
browser credentials cannot execute even without Origin, and browser Origins restrict
native credentials too. A deterministic faulty peer tests malformed handshakes and
envelopes, out-of-order replies, wrong correlation, negotiated admission, buffered
output, late timeout/cancellation replies, disconnect cleanup and lifecycle broadcasts
in both JavaScript environments. Native execution has separate installed-package
and malformed-peer acceptance.

Query/relationship acceptance in both environments covers all/any/none predicates,
entity restrictions, inherited persistent behaviour presence, ordered optional/duplicate
projections, reference contexts, detached results, directed multistep paths through
cycles/self-edges, root deduplication, deletion cleanup, read-only mutations and
explicit query/path/predicate/enumeration overflow. Faulty peers check exact echoed
columns, malformed cells/roots/edges, caller plan mutation, bounded input validation
and late-response validation after a deadline.

Persistent-declaration/lifecycle acceptance covers idempotent creation/removal,
declaration survival across creator disconnect, world isolation, generation changes,
paused editing, stop preserving declarations, read-only/negotiated-capability denial,
scoped instance inspection and explicit diagnostics overflow. Independent Rust
registrations supply available behaviour/service instances and real Ready/Failed
reports; lifecycle transitions reset those reports to Pending. Faulty peers cover
duplicate/wrong-kind/context diagnostics, invalid states/availability, UTF-8 message
bounds, malformed mutation/lifecycle replies and late-reply validation.

Schema-control acceptance covers complete linked installation, explicit refresh,
idempotence, exact versions, atomic conflict rejection, permission/world isolation,
preserved references/revisions and Rust source/fingerprint roundtrips. Faulty peers
exercise stale/concurrent refresh completion, failed verification, old in-flight codec
contexts, source metadata/UTF-8 faults and mutable input arrays. Paused Web Crypto
checks independent socket reading, verification admission/deadlines, cancellation,
disconnect and duplicate replies without publishing unverified or abandoned views.

Generated online acceptance runs fresh classes and copied/stale modules through real
Node/browser reads, conditional writes/removals and mixed optional projections. It
covers linked nominal models, reference scopes, bigint values, empty components,
method collisions, refresh/revision preservation, permission denial and nominal
type errors. Faulty peers verify pre-I/O contract checks for absent/empty results,
lookalike rejection, projection-array snapshots, malformed typed replies and old
in-flight generated-column contexts after refresh. Rust CLI/naming acceptance and
installed-consumer positive/negative types cover the generator boundary.

Execution acceptance uses real Node/Rust nested callbacks, Node-owned behaviours,
service replacement with original-owner completion, readiness failure/reset, pause,
stop, deadlines, cancellation, caller/callee disconnect and saturated nested admission.
Browsers invoke both Node and Rust and cannot import the Node entry point. Forged-peer
tests cover checked registration, dispatch identities/contracts/worlds, cooperative
cancellation, bounds/overflow, generic failures, registration uncertainty, inline
result limits and cancellation admission when ordinary slots are full.

Reactive acceptance runs in Node and the browser against Rust, with independent
writers, typed/copied/dynamic optional projections, snapshot detachment, encoded
equality, removals, path endpoint deletion, schema refresh, read-only feeds, lifecycle
isolation, async-iterator cancellation and disconnect invalidation. Native ownership
tests observe registration, readiness/failure reports, unregistration and replacement
disconnect without erasing query membership. Forged peers cover initial acknowledgement
ordering/correlation, sequence/world/operation errors, malformed cells/diagnostics,
terminal gaps, local overflow, pending-feed admission, retained row/item/byte bounds
and reserved/coalesced unsubscribe fences, including failed or uncertain cleanup.

Event acceptance uses fresh inherited/diamond helpers in both environments against
independent Node and Rust owners. It covers nominal/copied/dynamic payloads, linked
aliases, bigint/reference contexts, absence of replay, behaviour/service sources,
registration/readiness/pause/stop restrictions, replacement/disconnect/restored
addresses and payload bounds. The Rust SDK independently decodes Node event payloads
in both worlds. Forged peers cover event correlation, sequence/world/family errors,
malformed payloads/acknowledgements, explicit server gaps, local overflow and cancellation.
Installed consumers check typed subscriptions/publication, nominal payload errors and
the browser-safe publication boundary; CLI/naming acceptance covers the Events namespace.

Live caller acceptance uses independent Rust stream owners from Node and the browser.
It covers input/output, duplex and nested channels, optional results without handles,
nominal/reference payloads, bounded progress under a stalled consumer, original-owner
completion after unregistration/replacement, EOF/failure, pause/stop/deadline/abort,
iterator break and disconnect. Peer faults cover scope/key/role/sequence/credit errors,
pre-grant/post-EOF data, malformed bounds, live-call admission and scoped item failure.

Node implementation acceptance repeats the live caller suite from Node and Edge against
native TypeScript owners. Independent Rust callers verify duplex, nested Rust calls and
self calls, with attached behaviour entity contexts also covered. It checks post-result
signals, original-owner completion and replacement.
Native peer faults additionally cover unowned/missing/duplicate scopes, wrong roles,
fingerprints and worlds, malformed arguments before execution, checked registration
refusal, ordinary members of stream contracts, dispatch retention, late cancellation and
callee cancellation after its selected channel retires.

Transient-codec acceptance runs the installed package in Node and the browser, including
all ordinary golden vectors, nested call schemas, declaration bounds, reference scopes,
metadata detachment and malformed/cyclic descriptors. An independent Rust call codec
decodes the JavaScript-produced cases, enumerates exact element schemas and re-encodes
the values; both JavaScript environments match its bytes, declarations and rejections.

The runner also invokes `generate-typescript` on fresh linked/multi-version schemas,
compiles its output and a consumer with positive/negative type checks, and executes
the generated models in both Node and the browser. All 58 vectors pass through typed
component construction, nominal conversions and encode/decode. Additional checks cover
keyword/method/builtin collisions, linked and copied modules, discriminated variants,
stale fingerprints, malformed constructor/dynamic values, empty components, nested
aliases/options/results, cyclic application input and the stream boundary. Metadata-only
modules compile without an unused conversion table.

Finite HTTP acceptance exercises 2 MiB ordinary/generated arguments and results,
nominal references, nested Rust/Node calls, stream-bearing finite arguments, legacy
owners/callers and independent Rust callers in both worlds. Shared Node/browser peer
faults cover malformed/duplicate references, digest/length/encoding/status failures,
redirect refusal, bounded admission, upload withdrawal before request-ID allocation,
controls during slow downloads and abort/timeout/disconnect. Native peer tests reserve
dispatch identity across overtaking inline work and fence cancellation during body
preparation and result upload.

Durable blob acceptance uploads 33 chunks while world controls progress, verifies
independent Rust-uploaded content, full reads/ranges/empty objects, generated component
references, world/session isolation, capability rejection and cancellation/disconnect.
Node/browser peer faults cover SHA-256 padding boundaries, producer/length/digest errors,
headers, truncated/oversized bodies, changing totals, early iterator return, slot bounds,
stalled producers, empty-chunk starvation, response-body aborts and timeouts. Rust host
tests cover staged offsets, atomic commit, session-bound tokens, quota admission, expiry,
withdrawal during a stalled chunk and disconnect cleanup alongside the original PUT route.

Combined SDK acceptance uses `sdks/typescript/tests/fixtures/typescript/conformance.framework`
in fresh TypeScript bindings and a Node fixture owner connected to the
standalone runtime. It launches
`plugin-process.mjs` from the temporary installed npm package, sharing only schema
contracts. Node/browser callers send 2 MiB nominal assets whose entity/blob references
are checked against runtime state by the Node fixture owner. The Node owner reads the complete blob,
publishes a typed event and returns the large nominal value plus a live stream. Typed
query/event feeds remain active across a forced process kill and fresh registration;
the replacement must explicitly report readiness, and old endpoints remain fenced.
Pause permits admitted output to finish; stop terminates it and restart requires fresh
readiness. Repeated completed scopes and subscription closures exceed the SDK's live
table limits without exhausting capacity. Small caller/HTTP bounds and oversized-value
checks verify admission, while explicit caller reconnect creates new references/feeds
without replay. Child stderr and producer failures fail acceptance. Run the existing
`npm test` command to reproduce these scenarios with the earlier individual API suites.
Whole-prototype scene/renderer/persistence/clone scenarios and 1 GB workload measurements
remain the later #26 scope, dependent on the inspector, standard schemas and runtime app.

## Generated native plugin implementations

The `generate-typescript --distribution-dir` command produces an independent ESM
package with a generated `package.json`, exact direct dependencies and a TypeScript
build configuration. Use `--package-dir` when maintaining distribution metadata
yourself. Generated services and behaviours expose `bind(implementation)`, with context and
parameters inferred from the complete inherited schema contract. For example:

```typescript
import { runPlugin } from "@framework/world-sdk/node";
import { zivid_camera } from "@examples/zivid";

await runPlugin(zivid_camera.bind({
  async getColor2d(ctx) {
    throw new Error(`Implement PNG capture for entity ${ctx.entity.id}`);
  },
  async getZividFrame(ctx) {
    throw new Error(`Implement ZDF capture for entity ${ctx.entity.id}`);
  },
}));
```

The runner connects to one configured world using `FRAMEWORK_URL`,
`FRAMEWORK_CREDENTIAL` and `FRAMEWORK_WORLD`, registers all bound implementations,
renews readiness on lifecycle changes and unregisters on shutdown. The default
capabilities are Read and Execute. For embedded applications, use
`servePlugin(config, bindings, abortSignal)`. Hosts install schemas, declare
persistent instances and control lifecycle separately.

Behaviour contexts expose a required entity; service contexts expose no entity.
Streaming contexts expose a typed stream scope. To publish an event using the
calling target, use the generated event binding's `sourceFor(ctx)` with native
`publish`. Native consumer compile tests use TypeScript strict mode and verify
missing handlers and incorrect value types are rejected.
