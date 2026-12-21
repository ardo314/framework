# Asynchronous Python world client

Core NATS sessions use the runtime's HTTP session endpoint. See
[Core NATS setup and transport contract](nats.md) for deployment and SDK connection
configuration.

The `framework-world-sdk` package requires Python 3.11 or newer. It uses
`asyncio`, `websockets` 15.x and `httpx` 0.28.x. Install the local distribution from the repository:

```sh
python -m pip install ./sdks/python
```

Connect to a running runtime's existing world using a host-issued credential:

```python
import asyncio
import os
from framework_sdk import Client


async def main():
    async with await Client.connect(
        "http://127.0.0.1:7760/v2/sessions", os.environ["FRAMEWORK_TOKEN"]
    ) as client:
        world = await client.world(client.worlds[0])
        # Requires this exact schema already installed by the host.
        counter = "test:sdk@1.0.0/counter"
        entity = await world.create_entity()
        before = await world.get_component(entity, counter)
        await world.set_component(entity, counter, {"value": 7}, expected=before.revision)
        current = await world.get_component(entity, counter)
        print(current.value)  # {"value": 7}
        await world.remove_component(entity, counter, expected=current.revision)
        await world.delete_entity(entity)


asyncio.run(main())
```

## Imperative native plugin startup

Generated packages export `SCHEMA_SOURCES`, a complete exact installation closure.
With a native credential granting Read, Write, InstallSchema and Execute, a plugin
can ensure the schema and entity on each launch and attach its implementation:

```python
from examples_zivid import SCHEMA_SOURCES, zivid_camera
from framework_sdk import Capability, Client

class Camera(zivid_camera.Implementation):
    async def get_color2d(self, ctx):
        return b"example"

    async def get_zivid_frame(self, ctx):
        return b"example"

async def run(url, token):
    async with await Client.connect(url, token, [Capability.READ, Capability.WRITE,
            Capability.INSTALL_SCHEMA, Capability.EXECUTE]) as client:
        world = await client.world(1)
        await world.ensure_schema(SCHEMA_SOURCES)
        entity = await world.get_or_create_entity("example:camera:1")
        await entity.attach_behaviour(Camera())
        await client.run()
```

`world.attach_service(implementation)` and `world.attach_system(implementation)`
attach world-scoped implementations. The SDK registers each concrete behavior
once per connection and dispatches to attached entity objects. `client.run()`
manages readiness and cooperatively unregisters on exit. Host lifecycle control
remains separate. The existing explicit declaration and registration operations
are still available.

## Generated values and component adapters

Generate a Python module from the complete, explicitly supplied dependency set:

```sh
cargo run -p framework-schema -- generate-python sdks/python/tests/fixtures/sdk.framework --output bindings.py
```

Output is deterministic and uses LF on every platform. Without `--output`, source
goes to stdout. Invalid schemas and missing exact dependencies fail before replacing
an existing output; the compiler rejects overwriting an input schema.

```python
from framework_sdk import Client, Capability
from bindings import SCHEMAS, test_sdk_v1_0_0 as schema


async def write_counter(url, token):
    async with await Client.connect(url, token, [Capability.WRITE]) as client:
        # Explicit compiled local contracts require no reflection permission.
        world = client.world_with_schemas(client.worlds[0], SCHEMAS)
        entity = await world.create_entity()
        await schema.counter.Value(value=7).set(world, entity)
        return entity.id


async def read_counter(world, entity):
    before = await schema.counter.Value.get(world, entity)
    if before.value is not None:
        await schema.counter.Value(value=before.value.value + 1).set(
            world, entity, expected=before.revision
        )
    return before
```

Each package has a namespace (`test_sdk_v1_0_0`), with declaration namespaces
(`counter`, `point`) and exact `TYPE_ID`/`PACKAGE_FINGERPRINT` metadata. Components
have a `Value` dataclass; named definitions have PascalCase dataclasses such as
`schema.point.Point(x=1.0, y=2.0)`. Classes are frozen and fields are keyword-only.
Fields use snake_case; Python keywords append `_`. Collisions with adapter methods
receive numeric suffixes (`get` becomes `get_2`). Natural names are reserved before
suffixes are assigned. Package namespace collisions and coexisting exact versions
are handled the same way. Types named `none`, `true` or `false` become `None_`,
`True_` or `False_`. Component `Value` is reserved; named definitions with that
spelling receive a suffix.

Aliases remain distinct dataclasses (`Count(value=7)`). Enums wrap case strings
(`Status(value="active")`), flags wrap frozen sets
(`Permissions(value=frozenset({"read"}))`), and variants have `case` and `value`
fields (`Payload(case="point", value=Point(x=1.0, y=2.0))`). A unit payload is
explicitly `None`. Generated annotations use concrete classes, `Literal` case names,
`Some[T]`, `Result[Ok, Err]`, tuples, lists and scoped reference types. The SDK
includes a `py.typed` marker.

`value.to_dynamic()` and `Type.from_dynamic(value)` convert generated shapes and
retain nominal wrappers; scalar/schema validation happens through the shared codec.
`value.encode(world.codec)` and `Type.decode(world.codec, data)` check the owning
package and its exact dependency fingerprints before using the dynamic codec.
Component `get`, `set` and `remove` do the same, preserving scoped revisions.
Local contracts cannot grant permissions or replace installed schemas; the runtime
still checks every operation and fingerprint.

Generate the complete linked graph in one module: nested generated values use that
module's exact Python classes. Dataclass constructors do not range-check values;
encoding and writes validate widths, fields, cases, nominal types and world scope.
Shape conversion also bounds depth (32), visited nodes (32,768) and container
elements (4,096). No new wire mapping is introduced.

Concrete behaviours/services also have generated `Client` classes and a `register`
adapter. `Client` is reserved alongside component `Value`; a named value definition
with that spelling receives a deterministic suffix. Stream-valued positions are
annotated `StreamId[Element]`. Use `start_call()` to access a generated call
and its stream scope before awaiting its result; `start_call` is reserved when
allocating generated method names.

## Invocation and stateless implementations

`world.callable(concrete_id, entity=None)` binds one exact service singleton or
behaviour attachment. Behaviours require an entity from that world/connection;
services require no entity. Interfaces are not provider selectors. Inherited methods
are resolved from the same compiled schema graph.

```python
from framework_sdk import Client, Capability


async def read_service(url, token, concrete_id):
    async with await Client.connect(url, token, [Capability.READ, Capability.INVOKE]) as client:
        world = await client.world(client.worlds[0])
        target = world.callable(concrete_id)
        return await target.call("read", (), timeout_ms=5000)
```

Arguments use a dynamic ordered tuple; return values use the declared schema type.
No-return methods return the empty tuple dynamically. Framework failures raise
`RemoteError`; IDL `result` values return the ordinary `Result` value, including
domain errors. The host checks exact fingerprints, lifecycle/readiness and capacity.
Invoke permission is independent of native Execute permission. Generated local
`SCHEMAS` also permit an Invoke-only client without Read.

Generated concrete clients expose annotated async methods, including inherited ones:
`await schema.worker.Client(world).read(_timeout_ms=5000)` or
`await schema.device.Client(world, entity).direct(value=7)`. Parameters are keyword-only
and use generated value classes for nominal types. Named values convert through the
shared dynamic codec. Generated no-return methods return `None`; an explicit
`tuple<>` result remains `()`. `_timeout_ms` is reserved for the call deadline.

`await world.register(concrete_id, async_handler)` creates transient checked ownership
and returns a `Registration`. The handler receives `(context, method_name, arguments)`
for every admitted call. `CallContext` contains the world, optional entity, exact
concrete ID, relative timeout and cooperative `cancellation` signal. The SDK creates
no per-entity implementation objects. Durable application state belongs in world data;
device connections and other application-owned resources remain transient.

Generated `await schema.worker.register(world, handlers)` accepts a dictionary from
original IDL method names to async functions `(context, *parameters)`. It requires
every concrete/inherited method exactly, converts named arguments/results to
generated classes and checks return values through the transient call codec. Void handlers
must return `None`. See [the executable handler fixture](../sdks/python/tests/test_execution.py)
for an inline implementation and [the stream fixture](../sdks/python/tests/test_streams.py)
for stream-bearing implementations. Their context exposes `streams: StreamScope`.

Use `async with await world.register(...) as registration:` or explicitly call
`await registration.unregister()`. Dropping an active token while its event loop is
running queues bounded cleanup; async context managers provide deterministic teardown.
A cancelled/failed pending registration or interrupted explicit unregistration closes
that client connection to release any ambiguous ownership, including its other
registrations and outstanding calls.

Unregister blocks new admissions but retains an immutable local function table for
already-admitted dispatch. Replacing that concrete handler requires a fresh client
connection, because the wire has no handler epoch. Retired entries count toward the
connection's registration limit. Reconnect never restores ownership, readiness or calls.

Registration does not create a persistent attachment/singleton and does not make the
plugin ready. `await world.ready()` reports Ready for the latest lifecycle request
observed in the registration reply or lifecycle notifications. After a later world
transition, consume its notification before reporting readiness; stale reports remain
explicit errors. Read permission is unnecessary for registration/reporting when local
contracts are supplied. Lifecycle changes reset readiness, while registration
availability and persistent existence remain separate.

Handlers run as bounded application tasks outside the independent socket reader.
They can await world operations and nested calls, including self-calls. Nested calls
have independent identities/deadlines; application code must propagate parent
cancellation explicitly when appropriate. A handler can await
`context.cancellation.cancelled()` or inspect its reason. Stop, deadline, caller
cancellation/disconnect and transport loss signal cancellation. Pause admits no new
work but permits admitted work to finish. Stop remains effective for that admitted
call across restart. Cancellation does not prove that physical work has stopped.

`call = await target.start(...)` exposes its request ID, `await call.wait()` and
`await call.cancel()`. Cancelling/timing out a wait, leaving the call's async context
or dropping an unfinished call while the loop runs queues CancelCall. Call cancellation
does not undo mutations or side effects. Remote late results cannot revive a retired
wait. Request slots remain occupied until reply/teardown; a separate bounded control
queue and one reserved request slot allow cancellation at full ordinary capacity.
That reserved slot is counted independently: a delayed credit/finish/cancel reply
does not occupy an ordinary slot, including after a stream's terminal notification.
Both classes remain admitted until their reply or connection teardown, even if a
local waiter is canceled; a control reply cannot admit work beyond the ordinary limit.

`Config.max_incoming` and `max_registrations` default to 64 each. A full incoming
dispatch table, invalid dispatch correlation or failed control/completion transport
closes the connection. The control queue holds at most `max_pending + max_registrations`
entries; one worker sends them in order. Exception text from application handlers is
not transmitted; it produces a generic `implementation_error`. The protocol still
uses the original dispatch owner and validates results. Large finite invocation
bodies use the optional HTTP profile described below; streaming uses the common
invocation protocol.

## HTTP invocation values and durable blobs

`Config.http_transfers` defaults to true. If the server selects the HTTP profile,
dynamic and generated callable clients and registered implementations transparently
transfer Invoke/Dispatch argument and result bodies above half the negotiated frame
limit over HTTP. Small bodies stay inline. Value types and nominal conversions do
not change. Other world operations, events and stream items keep their frame limits.
The encoding limits for finite invocation bodies allow `Config.max_bulk_bytes`
(64 MiB by default); depth/item/array/string limits still apply. This is a whole-value
API and can allocate several bounded full-value copies. Use streams or blobs for
incremental application processing.

The HTTP authority comes from the HTTP session endpoint (the configured `http` or `https` authority); redirects, proxies, retries and reconnect resume are disabled.
HTTPS uses ordinary certificate verification. Every HTTP operation authenticates
with the live negotiated session, and temporary bodies bind to exact world,
direction, operation and request identity. Downloads verify length and SHA-256
before decoding. Failed downloads fail the affected caller wait or report a
dispatch failure; they never reroute/replay execution. `HttpError.status` exposes
an HTTP rejection (zero for a transport failure), without returning response bodies
or credentials. Malformed session reference context closes the session.

`Config.max_transfers` bounds concurrent HTTP operations (eight by default), with
immediate `BusyError` at capacity. The request timeout bounds each operation,
including an incremental upload producer. Upload preparation precedes request ID
allocation and invocation deadline admission. Interrupted preparations attempt
DELETE withdrawal; server expiry bounds unreachable cleanup. The reader continues
processing controls while downloads run. Preparing dispatch identities are reserved
immediately, preserving cancellation and ordering when later inline calls arrive.
Disconnect cancels active HTTP work, so an application awaiting HTTP I/O can receive
`asyncio.CancelledError`. Applications must still handle uncertain mutation outcomes.
See [the wire contract](http-values.md) for server quotas and lifetime rules.

`world.blobs` provides durable content access, independently of lifecycle activation:

```python
import hashlib


async def store_asset(world, chunks, length, digest):
    # chunks is an async iterator of bytes, each at most 64 KiB.
    blob = await world.blobs.upload(chunks, length=length, sha256=digest)
    first = await world.blobs.read_range(blob, 0, 1024)
    print(first.offset, first.total, first.data)
    return blob


async def small_asset(world):
    return await world.blobs.upload_bytes(b"asset")


async def consume_asset(world, blob):
    digest = hashlib.sha256()
    async for chunk in world.blobs.read(blob):
        digest.update(chunk)  # Each chunk is at most 64 KiB.
    assert digest.digest() == blob.key
```

`upload` validates the supplied length and 32-byte SHA-256 digest locally and on the
server before returning a world-scoped `Blob`. `upload_bytes` hashes bytes already
in application memory. Uploads require Write, reads require Read. Reads reject
references from other worlds/connections. A same-world digest alone does not grant
access: only successful upload or trusted host restore/clone can do so. The SDK
defaults to a 16 GiB content limit (`Config.max_blob_bytes`); server quotas also apply.

`read_range(blob, offset, length=65536)` returns `BlobRange(data, offset, total)`.
Length must be 1..65536; the final range clamps at EOF. Invalid/empty ranges return
HTTP 416. `read(blob)` iterates ranges and verifies the whole content digest only
after full consumption, including empty content. Partial reads or an early iterator
exit cannot verify the whole digest; already yielded chunks are not buffered for
rollback. Content length, range metadata and digest identity are checked on each
response. No full-size allocation is needed for incremental upload/read. A producer
can still retain its own arbitrary memory. Attach blob references to stored world
data before the host's collection grace expires; call-local references alone do
not retain content. See [blob retention and recovery](blobs.md).

## Typed invocation streams

Use `await target.start(method, arguments)` for dynamic values, or
`await generated_client.start_call(method, arguments)` for generated values.
Both return a call with `await call.streams()`, `await call.wait()` and
`await call.cancel()`. The stream scope arrives at admission, before the method
result. `streams()` returns `None` for an ordinary signature. Generated positional
argument tuples and results are converted using the module's exact bindings;
stream endpoint items use the same nominal conversion. The normal generated method
shortcuts and `target.call()` return only the method result: use `start_call()` or
`start()` when you need stream endpoints or early input delivery.

```python
from framework_sdk import StreamId

# The schema method accepts stream<u64> and returns u64.
async with await client.start_call("sum", (StreamId(1),)) as call:
    scope = await call.streams()
    sender = await scope.sender(1)
    for number in range(10):
        await sender.send(number)
    await sender.close()
    total = await call.wait()
```

A signature `stream<T>` carries a nonzero producer-local `StreamId[T]`; dynamic
calls also accept plain nonzero integers at stream nodes. These numbers declare
channels and grant no authority by themselves. `scope.sender(id)` takes the local
producer endpoint; `scope.receiver(id)` takes the peer's endpoint. Each can be taken
once. Endpoints derive their element schema from the admitted argument/result/item,
retain the connection/world/invocation context and cannot be passed to another call.
Caller and callee IDs are separate namespaces. Declared IDs cannot be reused within
one producer/invocation, including after EOF. Nested item handles use the parent's
producer namespace. Closing a parent leaves child and sibling channels open.

`sender.send(value)` validates the typed item, waits for receiver credit and waits
for runtime acceptance. `sender.close()` sends EOF without spending data credit;
`sender.fail(text)` sends ordered failure (at most 256 UTF-8 bytes). A receiver
supports `async for item in receiver` or `await receiver.recv()`. EOF raises
`StopAsyncIteration`; a producer failure raises `StreamError(reason)` after its
accepted items. An item whose type is `option<T>` may itself be `None`, distinct
from EOF. Pulling an item queues credit replenishment synchronously before returning;
cancelling a waiting `recv()` cannot silently consume it.

A result can return while output channels remain open. Obtain the scope before
`wait()`, then use `scope.receiver(result_id)` and consume the returned stream.
Implementation handlers receive `context.streams`. For output streams, retain an
application task that takes the declared sender and produces items after returning
the handle; claiming the sender before returning its declaration would wait for
admission. Application tasks must observe stream/cancellation errors and manage their
own lifetime, just as any other application work.

Use endpoint async context managers, explicit EOF/cancel and the call's async
context manager for deterministic cleanup. Dropping an unfinished endpoint while
the loop is running schedules cancellation of the invocation. Leaving a call context
cancels unfinished work/channels; endpoints that have already sent or consumed EOF
are allowed to finish their acknowledgements. `await scope.ended()` observes the
terminal reason. Explicit endpoint/scope cancellation queues bounded control work
and marks that scope `local_cancelled`; server teardown may report `call_ended` to
the peer. Cancellation does not undo an accepted item or prove a device stopped.
A send interrupted after spending credit withdraws the invocation instead of
refunding credit or replaying an uncertain sequence. Cancelling a send still waiting
for credit has no send side effect.

Pause permits admitted streams to finish; stop, deadline, cancellation or participant
loss abort them. The original invocation deadline remains after method return.
Unregistration blocks new calls while streams on the connected admitted owner can
finish. A completed handler's driver acknowledges subsequent cancellation. Reconnect
creates fresh contexts with no stream replay/resumption; old endpoint objects remain
terminal. Forward values across invocations through new channels, as demonstrated by
the Python fixture bridge in the conformance suite.

Local `Config` defaults are 128 stream scopes, 256 endpoint entries, 16 total declared
handles per invocation, receiver window eight and eight concurrent stream requests
(`max_stream_scopes`, `max_streams`, `streams_per_call`, `stream_window`,
`stream_pending`). Endpoint entries and IDs remain reserved until scope teardown.
The server can grant smaller windows/item byte caps; the Python receiver clamps its
credit to its own window, bounded to 256. Data plus one EOF fit in each receiver
queue. Encoded items obey the server's advertised byte cap and the SDK codec's depth,
item and array limits. Stream requests have separate bounded admission; coalesced
credit/finish/cancel commands use the reserved control slot. Request IDs are assigned
under the send lock only after admission, preserving wire order. A stalled stream
does not consume ordinary/control capacity. Local scope/endpoint capacity violations
or malformed stream frames explicitly close the connection. Typed item decode errors
withdraw the affected invocation; they are never exposed as partially decoded values.

`CallValueCodec` is an explicit transient codec: `encode()` accepts stream IDs,
`decode()` returns `CallValue(value, streams)` with detached `StreamValue(id, element)`
declarations, and `encode_declared()` returns bytes plus declarations for adapters.
It does not register routes. Ordinary `ValueCodec`, stored components and application
events continue to reject live streams. See [the runtime stream contract](streams.md)
for wire layouts and server guarantees.

## Structural queries

`world.query(filter=..., project=..., related=...)` performs one consistent finite
read. Projection entries can be exact component ID strings (dynamic dictionaries)
or generated component classes (typed dataclasses), in any combination:

```python
from framework_sdk import EntityFilter, Presence, RelationshipMatch, RelationshipStep


async def counters(world, entities):
    # Counter is a generated component Value class imported from your bindings.
    from bindings import test_sdk_v1_0_0 as schema
    Counter = schema.counter.Value
    result = await Counter.query(
        world, filter=EntityFilter(entities=tuple(entities))
    )
    for row in result.rows:
        counter = row.components[0]  # Counter | None
        print(row.entity.id, None if counter is None else counter.value)
    return result
```

`QueryResult` contains `columns` (exact IDs and fingerprints) and ascending unique
entity `rows`. Each row has an entity scoped to this world/connection and an ordered
`components` tuple. Absent components are `None`; projection alone does not require
presence. Repeated columns remain repeated. An empty projection returns identities.
Generated `Counter.query` has return annotation `QueryResult[Counter]` and projects
one optional Counter cell. Mixed `world.query` results have heterogeneous cells.

`EntityFilter` combines `all`, `any` and `none` tuples of `Presence.component(id)`,
`Presence.behaviour(id)` and `Presence.interface(id)`. An empty `any` imposes no
restriction. Presence is structural and includes unavailable attachments and
inherited interfaces. `entities=None` permits all roots; `entities=()` matches
nothing. Duplicate identities do not duplicate results; deleted identities are
absent. Foreign-world and old-connection identities fail before sending.

Each `RelationshipMatch(path, target)` requires a nonempty finite sequence of
`RelationshipStep(type_id, incoming=False)` and an endpoint `EntityFilter`.
The path follows exactly that many directed hops. All matches must succeed, with
independent endpoints; multiple paths reaching the same root return it once.
Cycles are permitted within the explicit finite path. There are no arbitrary field
predicates, recursive paths, wire cursors or retained snapshots.

Input collections must be lists or tuples, with at most 4,096 entries; filter/path
models copy those collections into tuples. Requests and replies also remain under
the negotiated metadata/byte bounds and runtime query/work limits. Exceeding a
server limit raises `RemoteError` (for example `result_limit`) rather than returning
truncated rows. Columns, row identities, optional-cell arity and encoded values are
validated before a result is exposed. Results own their decoded values; later
mutations do not update a previously returned result. Read again for current data.
Query cells do not contain conditional revisions: use `get_component`/typed `get`
when an expected revision is needed.

## Metadata pages

Use `BrowseRequest(BrowseKind.ENTITY, search="12", limit=100)` with
`await world.browse(request)`. The page's `next` key is the next exclusive `after`
boundary. A short or empty page can have a continuation. `None` ends the range.
Other kinds browse behaviours, services, systems, attached component IDs and
plugin lifecycle reports. Components require a world-bound entity. Behaviours
optionally restrict to one entity.

```python
from framework_sdk import BrowseKind, BrowseRequest

request = BrowseRequest(BrowseKind.COMPONENT, entity=entity)
async with await world.subscribe_browse(request) as feed:
    print(feed.snapshot.rows)
    change = await feed.next()
    print(change.snapshot.exists, change.snapshot.rows)
```

These are consistent current metadata reads, without retained traversal snapshots
or component payloads. Row keys advance in order. Restart to see insertions
behind the cursor. Subscription cancellation and continuity loss follow the
ordinary subscription contract. See [the wire contract](protocol.md#bounded-metadata-browsing).

## Declarations, relationships and diagnostics

`attach_behaviour(entity, type_id)`/`detach_behaviour(...)`,
`declare_service(type_id)`/`remove_service(...)` and
`declare_system(type_id)`/`remove_system(...)` operate on persistent instances.
Declarations and attachments are idempotent; removals return whether they changed
the world. They do not register an implementation. The runtime rejects removing an
instance still referenced by a transient implementation registration.

`add_relationship(source, type_id, target)` and `remove_relationship(...)` return
whether the directed tuple changed. `relationships()` lists scoped source/target
entities and exact relationship type IDs. Entity deletion removes incident edges.
Type IDs for these operations and query filters are checked against the local
schema view; these existing wire operations carry nominal IDs. Projected component
columns and component values additionally carry exact fingerprints. Refresh the
schema view before using types installed externally.

`instances(entity=None)` returns detached behaviour, service, system and lifecycle
report diagnostics. Selecting an entity restricts behaviour rows to that existing
entity; singleton and report lists still describe the world. `Availability` reflects
registration presence independently of world lifecycle and readiness. Diagnostic
type IDs may describe newly installed schemas absent from an older local view.
No provider IDs or application execution objects are introduced.

## Lifecycle and schema installation

`await world.lifecycle()` inspects the target with Read permission.
`world.lifecycle(LifecycleAction.START/PAUSE/STOP)` requires Lifecycle permission
and returns a `LifecycleStatus` containing state and generation. A lifecycle-only
client can use generated local contracts without Read. Same-target requests retain
the generation. Start is immediate with independent plugin readiness; pause blocks
new admissions and stop requests cooperative cancellation. These target changes
do not prove that physical work has stopped.

`(await client.next_notification()).lifecycle_status` converts a lifecycle
notification to a status scoped to that connection and world.
`world.report_lifecycle(status, PluginState.PENDING/READY/FAILED, message="")`
requires Execute and a live execution owner in that world. The server rejects stale
generations; the SDK rejects another world's or connection's status before sending.
Only Failed accepts a diagnostic message, bounded to 4,096 UTF-8 bytes. Checked
registration supplies the initial reportable request even for Execute-only clients.

`world.install_schemas(sources)` requires InstallSchema and sends 1..16 complete IDL
texts with their complete dependency set to the Rust compiler. Conflicting or invalid
packages do not partially install. Installation does not fetch reflection afterward,
so an install-only client's successful mutation cannot be mistaken for a failed
Read. Call `await world.refresh_schemas()` with Read permission explicitly. Refresh
validates the complete reply before replacing this view's schemas/codec and keeps
its existing entity/reference scope. A failed refresh preserves the previous view.

The default requested capabilities are Read and Write. The server intersects these
with the credential grant; `client.capabilities` and `client.worlds` expose the
negotiated permissions and world handles. A failed operation raises `RemoteError`
with a stable `code` and a bounded server `message`. Other SDK failures derive from
`FrameworkError`, including `ValueError`, `ProtocolError`, `BusyError` and
`ClosedError`. Timeouts use Python's `TimeoutError`; cancellation propagates
`asyncio.CancelledError`. Application code can distinguish a revision conflict from
transport failure without parsing human-readable text.

## Reflection and dynamic values

`await client.world(handle)` fetches canonical reflection through operation 2. It
checks package identities, domain-separated SHA-256 fingerprints and exact dependency
fingerprints. Reflection comes from the authenticated runtime's compiler-validated
schemas; Python does not compile IDL or claim to independently revalidate the entire
compiler's semantic rules. `world.schemas.packages` and
`world.schemas.declaration(type_id)` return detached metadata. If additional schemas
are installed externally, refresh this view or fetch a new world view for fresh reflection.

Components are exact field dictionaries, encoded in schema field order. Unknown or
missing fields fail. `world.codec` also encodes/decodes reflected value descriptors
with the ordinary schema-directed CBOR profile. Python values map as follows:

| Schema value | Python value |
| --- | --- |
| Integers | Range-checked `int`; `bool` is rejected as an integer |
| f32/f64 | `float`; declared wire width retained, f32 rounded on write, NaN normalized |
| bool, char, string | `bool` and Unicode `str`; char requires one Unicode scalar |
| Record/component | Dictionary with every exact field name |
| Named alias/record/enum/flags/variant | `Named(exact_type_id, value)` |
| Enum, flags | Case string, `frozenset` of case strings |
| Variant | `Variant(case, payload)`; unit payload is `None` |
| Tuple, list | `tuple`, `list`; direct `list<u8>` normalizes to `bytes` |
| Option | `None` or `Some(value)`; `Some(None)` preserves nested absence |
| Result | `Result(ok, value)`; unit payload is `None`, empty tuple payload is `()` |
| References | `Entity`, `Behaviour`, `Service`, `Blob` bound to one `Scope` |

Entity and reference addresses need not resolve to existing targets. References
from another world or connection fail even when their numeric IDs match. Blob keys
remain addresses; the codec does not authorize or fetch blob bytes. Ordinary values
reject stream types.

## Connection and resource behavior

One independent reader handles replies and lifecycle notifications. Requests are
correlated by ID, world and operation and may complete out of order. IDs increase
under a send lock. Malformed envelopes, unsupported server requests and notification
overflow close the connection and fail pending work. `client.failure` retains a
bounded diagnostic without raw messages or credentials. `next_notification()` yields
world-scoped lifecycle notifications; it raises after disconnection. Cancellation
notifications bypass that queue and signal the admitted handler directly. Query/instance changes and application events route directly to separate bounded
subscription queues, bypassing the lifecycle diagnostic queue.

`Config` defaults to 1 MiB frames, 32 pending requests, 32 queued notifications, 16 subscriptions, 32 queued changes per subscription
and a 10-second request timeout. Negotiation can lower frame and pending-request limits.
The codec additionally bounds depth (32), items (32,768), arrays (4,096) and UTF-8
strings (256 KiB). It builds a bounded intermediate CBOR tree before applying schema
checks. HTTP invocation bodies have a separate negotiated byte bound. Proxy auto-discovery is disabled;
the supplied endpoint is connected directly. HTTPS uses HTTPX's
normal TLS verification.

A cancelled or locally timed-out sent request retains admission until its reply or
connection teardown. This bounds abandoned work; cancellation does not roll back a
mutation. Disconnect or a send timeout may leave a mutation's outcome unknown.
Create a new `Client` explicitly to reconnect. Requests are never replayed, and old
world/entity/revision handles cannot be reused on the new connection. Revision
handles also remain subject to the server's bounded eviction policy.

## Subscriptions and application events

`await world.subscribe_query(filter=..., project=..., related=...)` returns an
atomic `snapshot: QueryResult`, followed by ordered `QueryChange` objects from
`await feed.next()` or `async for change in feed`. Changes contain `sequence`,
complete `added`/`updated` rows and `removed` entity handles. Apply each change as
one unit: remove, add, then replace updated rows. Generated component classes work
in projections, and `await MyComponent.subscribe(world, filter=..., related=...)`
selects that generated component. `await world.subscribe_instances()` similarly
returns an initial `Instances` snapshot and subsequent `InstanceChange` objects
containing full replacement snapshots. Execution availability stays separate from
structural membership. The `snapshot` property is the initial observation, not an
automatically updated cache; it is cleared when continuity ends.

```python
async with await world.subscribe_query(project=(Counter.Value,)) as feed:
    rows = {row.entity: row for row in feed.snapshot.rows}
    async for change in feed:
        for entity in change.removed:
            rows.pop(entity, None)
        rows.update((row.entity, row) for row in change.added + change.updated)
```

A dynamic event source is `world.callable(concrete_id, entity).event(name,
contract=interface_id)`; omit `entity` for services and `contract` for the concrete
view. The selected contract must belong to that concrete type's inheritance graph.
`await source.publish(payload)` validates through the world codec; `await
source.subscribe()` produces live `ApplicationEvent(sequence, payload)` objects.
Generated event classes live beside their declaring interface's generated values:
`Events.Changed.source(world, concrete_id, entity)` converts nominal payloads with
the module's exact bindings and carries the generated payload type. Inherited
contract views, including diamonds, share the same event origin. Only the current
Running/Ready native implementation owner can publish; reads can subscribe while
inactive or unavailable. Feeds survive publisher loss/replacement but cannot replay
events. Systems are not event sources.

Use `async with await ...subscribe()` or explicitly `await feed.unsubscribe()` to
release a feed. Cancellation waits for the server acknowledgement fence and discards
queued local changes. Dropping a handle does not cancel: the bounded client table
retains it until unsubscribe, terminal notification or disconnect. Concurrent
`next()` calls distribute changes among waiters; they do not broadcast them.
Cancelling or timing out creation/cancellation closes the uncertain session.

`Config.max_subscriptions` and `subscription_capacity` bound the local table and
individual queues independently of server limits. Local overflow or a sequence gap
ends only the affected feed and schedules cancellation through the reserved control
request slot. Failure to cancel closes the connection. No feed task is created until
cleanup is needed. A server terminal, local gap or disconnect discards queued changes,
clears the initial snapshot and wakes waiters with `SubscriptionEnded(code, cause)`:
state feeds use `resync_required`, event feeds use `event_gap`. Local causes include
`local_slow_consumer`, `sequence_gap` and `transport_disconnected`; server causes are
`slow_consumer` and `observation_limit`. Successful explicit cancellation instead uses
`cancelled`/`unsubscribe`. These errors remain observable on subsequent reads.
Create a new state subscription for a fresh atomic snapshot. Missed events are
unrecoverable. Reconnect creates a fresh client and new subscriptions, without replay.
Malformed feed frames close the connection; unrelated replies and feeds continue
normally after an isolated slow-consumer gap. See [subscriptions](subscriptions.md)
and [events](events.md) for runtime admission, payload bounds and lifecycle contracts.

## Validation

```sh
python -m pip install './sdks/python[typecheck]' ./examples/bindings/py/examples_camera ./examples/bindings/py/examples_zivid
python sdks/python/tests/run_conformance.py
```

The runner builds and launches the standalone `framework-runtime` executable and
a Python fixture owner, generates fresh Python bindings with the schema
compiler, runs the installed Python package's tests, and checks a
Python-written `u64::MAX` with the Python fixture owner. See [SDK integration](sdk-integration.md)
for the process boundary and reproducible commands. Tests cover all 58
shared vectors using actual reflected schemas, truncated/malformed CBOR, exact
nominal/world identities, component mutations, revision conflicts, capability
restrictions, concurrency, reconnect, reply correlation, cancellation, timeout,
notification overflow and disconnect, generated annotations/name collisions,
nominal conversions, typed component revisions and Write-only contracts with stale
fingerprint rejection. CI runs on Windows/Linux with Python 3.11 and
3.14. World/query coverage includes optional typed projections, filters, directed
paths, declaration diagnostics, lifecycle/report scoping, schema install/refresh,
capability denials, server result limits and malformed operation replies.
Execution coverage includes generated/dynamic calls, Python fixture nested execution,
domain results, cancellation/deadlines, capacity, malformed dispatch, registration
cleanup, unregister/replacement, disconnect/reconnect, pause/stop and renewed readiness.
The Python SDK acceptance scope and merge status are tracked in
[issue #21](https://github.com/ardo314/framework/issues/21).

Subscription coverage includes snapshot/write races, optional duplicate typed projections,
membership and relationship-path changes, instance availability after plugin loss,
immediate notifications, cancellation fences, local/server gaps, malformed feed frames,
read-only denials, generated nominal event payloads, inherited diamond contracts,
publisher replacement, fresh reconnect and bidirectional Rust/Python event exchange.

Stream acceptance covers input/output/duplex/self/nested channels, generated nominal
items through alias/option/record shapes, ordered failure after items, credit stalls
with cancellation at full ordinary admission, interrupted sends and receives, exclusive
endpoint claims, EOF acknowledgement, owner loss, pause/deadline/disconnect, malformed
scope/key/credit/sequence/payload frames and real Python fixture nested duplex bridging.

HTTP acceptance covers generated/dynamic 2 MiB arguments/results, Python fixture nested
round trips, inline-only negotiation, incremental blob uploads/ranges/empty content,
capability and world/connection fencing, integrity failure and disconnect cleanup.
Adversarial peer tests exercise malformed references, length/hash/status/redirect
failures, cancelled upload withdrawal before request ID allocation, bounded slow
downloads with live controls, and dispatch ordering/cancellation during preparation.

Combined conformance uses a separate Python plugin process and a Python fixture
implementation connected to the same loopback host. Python persists a blob root,
The fixture owner verifies the decoded nominal entity/blob references against world state and writes
a verification component, and Python returns a 2 MiB nominal result containing a live
output stream. Typed query and event feeds observe the mutations and publication while
the call progresses. Repeated calls under a one-scope/one-stream-request configuration
check completed scope release. A separate scenario forcibly kills the Python plugin
process during a returned live stream, observes unavailable registration without losing
persistent state, and rebinds a fresh owner with explicit readiness. Existing event feeds
continue without replay; old streams and caller connection handles remain fenced.
Mixed calls also cover pause continuation, stop termination and readiness after restart.
Subscription cancellation releases a bounded table slot, oversized local values fail
before handler admission, and stream-scope overflow wakes waiters and clears transient
state. These are acceptance scenarios, not throughput or real-time guarantees.

## Generated plugin implementations

The `generate-python --distribution-dir` command produces an installable bindings
package with a generated `pyproject.toml` and direct root API. The manifest pins
the SDK and exact resolved direct schema dependencies. Use `--package-dir` when
maintaining distribution metadata yourself. Generated concrete services and behaviours expose an abstract `Implementation` class
with all inherited handlers, a typed `Client`, and `bind(implementation)`.
For example, the generated Zivid schema can be implemented as follows.

```python
from framework_sdk import BehaviourContext, run_plugin
from examples_zivid import zivid_camera

class Camera(zivid_camera.Implementation):
    async def get_color2d(self, ctx: BehaviourContext) -> bytes:
        raise NotImplementedError

    async def get_zivid_frame(self, ctx: BehaviourContext) -> bytes:
        raise NotImplementedError

run_plugin(zivid_camera.bind(Camera()))
```

Service handlers receive `ServiceContext`; behaviour handlers receive
`BehaviourContext` with a required entity. Streaming handlers receive the corresponding
streaming context with a typed stream scope. Generated `start_<function>` methods return
typed call handles, including a nonoptional stream scope for streaming functions.
Use the generated event binding's `publish(ctx, payload)` method for events.

The runner obtains `FRAMEWORK_URL`, `FRAMEWORK_CREDENTIAL` and `FRAMEWORK_WORLD`
from the environment, selects one world, registers the bound implementations and
reports readiness on lifecycle changes. It cleans up registrations and the connection
on shutdown. Use `serve_plugin(..., config=PluginConfig(...), stop=event)` inside an
existing asyncio application. A host must install schemas, create instances and control
world lifecycle separately. The default runner requests Read and Execute.

Install the `typecheck` extra and run the conformance suite for strict Pyright checks
of freshly generated bindings and positive/negative plugin consumers.
