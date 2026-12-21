# session protocol and authenticated world operations

The standalone runtime executable hosts the world engine's public network protocol.
It provides authenticated [NATS sessions](nats.md) through `/v2/sessions`, and
temporary HTTP bodies at `/v1/transfers/{token}`;
there is no duplicate REST world API. Finite typed invocation transfers are described
in [http-values.md](http-values.md); durable content is described in [blobs.md](blobs.md).
Reactive query and instance subscriptions are described in
[subscriptions.md](subscriptions.md), and typed application events in
[events.md](events.md). Typed invocation streams are described in [streams.md](streams.md).
The [standalone runtime](runtime.md) starts this host as its own process. Independent
SDKs implement the public contract without depending on this implementation crate.

Start it with `cargo run -p framework-runtime -- serve` after initial setup;
see [runtime configuration](runtime.md) for credentials, world grants, storage and
Origins. Engine and host types are private to the binary; there is no library
embedding API. Shutdown rejects new sessions, releases registrations, drains the
listener and performs a final checkpoint. TLS termination is a deployment concern.
Fine-grained ACLs, credential rotation and revocation policy remain separate work.

## Envelope and handshake

Each ordinary NATS message payload contains one CBOR array:

`[version:u16, kind:u8, id:u64, world:option<u64>, operation:u16, body:bytes]`

The metadata mapping reuses the bounded value profile: shortest integer/length headers,
definite arrays and strings, and option `[]`/`[value]`. Body bytes contain a second,
operation-specific CBOR value. Application component bytes inside that body remain
separate values with their own exact schema context. Reflection includes existing
canonical JSON artifact bytes; it does not invent a replacement schema format.

Kind 0 is request, 1 reply, 2 framework error and 3 unsolicited notification. Version
is currently 1. Accepted version-1 client request IDs are nonzero and strictly
increasing for the entire session; failed operations also consume their IDs.
Replies/errors copy the request ID, world and
operation. Notifications use ID 0. Server-issued Dispatch requests use a separate,
monotonically increasing ID space; implementation replies/errors echo that ID, world
and operation without consuming client request IDs. Client notifications are rejected.
There is no response cache or automatic replay. For example, a CreateEntity request
with ID 1, world handle 1 and empty-tuple body has exact hex `860100018101044180`.

The first request is Hello (operation 0), version 1 and world None, posted to the
HTTP session endpoint. The ready handshake and sequence headers are specified in
[the NATS contract](nats.md). The Hello body is:

`[token:text, offered_versions:list<u16>, value_profiles:list<text>, requested_caps:list<u8>]`

The server requires protocol 1 and `framework-value-cbor-v1`. Capabilities are 0 Read,
1 Write, 2 InstallSchema, 3 Execute, 4 Lifecycle and 5 Invoke. A direct `list<u8>` is a CBOR byte
string, including capability lists. Negotiated capabilities are the intersection with
the credential grant; requesting extra permissions cannot upgrade the session.

Hello replies with:

`[session:bytes, negotiated_caps:list<u8>, authorized_worlds:list<u64>, max_message_bytes:u32, max_pending:u16, value_profile:text]`

The session is a fresh independently random 24-byte execution-local identity. For
sessions negotiating `framework-value-cbor-v1+http-v1`, it also authorizes temporary
HTTP transfers and must be kept secret. Offer both the ordinary value profile and
that optional composite profile; the server echoes the composite profile only when
offered. Peers offering only the ordinary profile retain inline frame limits.
World handles are nonzero opaque server-lifetime numbers
assigned to loaded worlds and filtered by the grant. They expose no core store/world
counters and are not portable identities. All later world operations require an
authorized world handle; absent, unknown and unauthorized handles return the same
`world_forbidden` error. Hello and Worlds use world None. Hosts provision worlds;
this protocol does not create/delete worlds or automatically extend grants.

Host-issued bearer credentials travel only in Hello, not URLs, cookies or HTTP headers.
HTTP uses the independently random live session credential in a header; transfer
tokens in paths never authorize access on their own. Grants
store token hashes and compare fixed-size digests in constant time. Debug output
omits envelope bodies and credential hashes; handshake buffers are released after
authentication. Invalid authentication/negotiation rejects bootstrap with a bounded
error when a valid envelope is available. Malformed subsequent messages retire the
session without attempting to recover a request ID.

Browser credentials can never grant Execute, even when used without Origin. Any
connection supplying an Origin must match the host's exact allowlist and is further
restricted from Execute, even with a native credential. Native credentials are issued
by the host; no client-supplied role declaration or SDK convention grants execution.
Registration/unregistration, lifecycle reports and event publication require negotiated Execute on the
server, including raw protocol attempts. Browser read/write/invocation grants remain possible.

## Operation bodies

Notation: `U` = u64, `T` = text, `B` = byte string, `O<X>` = option, `L<X>` = list.
Tuples are arrays; `[]` means the empty tuple. Component schema references always
contain the exact component ID and owning package fingerprint. Acknowledgements
confirm in-memory application, not disk durability.

| Code | Operation and capability | Request body | Reply body |
| --- | --- | --- | --- |
| 1 | Worlds, authenticated | `[]` | `L<U>` authorized handles |
| 2 | Schemas/reflection, Read | `[]` | `L<[package:T,fingerprint:T,canonical_json:B]>` |
| 3 | InstallSchema, InstallSchema | `[sources:L<T>]` | `[]` |
| 4 | CreateEntity, Write | `[]` | local entity `U` |
| 5 | DeleteEntity, Write | `[entity:U]` | `[]` |
| 6 | GetComponent, Read | `[entity:U,type:T,fingerprint:T]` | `[value:O<B>,revision:B]` |
| 7 | SetComponent, Write | `[entity:U,type:T,fingerprint:T,value:B,expected:O<B>]` | `[]` |
| 8 | RemoveComponent, Write | `[entity:U,type:T,fingerprint:T,expected:O<B>]` | changed `bool` |
| 9 | Query, Read | `[Filter,columns:L<[type:T,fingerprint:T]>,paths:L<Path>]` | `[columns,L<[entity:U,cells:L<O<B>>]>]` |
| 10 | AttachBehaviour, Write | `[entity:U,concrete:T]` | `[]` |
| 11 | DetachBehaviour, Write | `[entity:U,concrete:T]` | changed `bool` |
| 12 | DeclareSingleton, Write | `[kind:u8,concrete:T]` | `[]` |
| 13 | RemoveSingleton, Write | `[kind:u8,concrete:T]` | changed `bool` |
| 14 | Register, Execute | `[concrete:T]` | `[state:u8,generation:U]` |
| 33 | SchemaSources, Read | `[]` | `L<[package:T,fingerprint:T,comment_free_source:B]>` |
| 34 | RegisterChecked, Execute | `[concrete:T,fingerprint:T]` | `[state:u8,generation:U]` |
| 35 | GetOrCreateEntity, Write | `[key:T,existing:U]` | `U` |
| 36 | EnsureSchemas, Read (+ InstallSchema if missing) | `[L<[package:T,fingerprint:T,source:T]>]` | `[]` |
| 37 | Browse, Read | `BrowseRequest` | `BrowsePage` |
| 38 | SubscribeBrowse, Read | `BrowseRequest` | `[subscription:U,sequence:U,snapshot:BrowsePage]` |

GetOrCreateEntity atomically resolves or creates a world-local entity. A nonzero
`existing` explicitly adopts an existing unkeyed entity. Zero requests allocation
if the key is absent. Keys are exact UTF-8 strings of 1–256 bytes without control
characters; duplicate key/entity bindings fail with `entity_key_conflict`. The
same key can exist independently in other worlds. Deletion releases the key.
Snapshots retain key bindings; old snapshots without them remain readable.

EnsureSchemas compares the expected package fingerprints with installed metadata.
If all are present it succeeds without recompilation. Missing packages require
InstallSchema and a complete linked source closure. The server compiles the closure,
checks every exact package fingerprint before installing, and rejects conflicting
inputs atomically. Generated SDK packages provide these source rows.
| 15 | Unregister, Execute | `[concrete:T]` | `[state:u8,generation:U]` |
| 16 | Lifecycle, Read for inspection / Lifecycle for transitions | `[action:u8]` | `[state:u8,generation:U]` |
| 17 | ReportLifecycle, Execute | `[generation:U,status:u8,message:T]` | `[]` |
| 18 | Relationship, Write for changes / Read for enumeration | `[action:u8,source:U,type:T,target:U]` | changed `bool` or `L<[source:U,type:T,target:U]>` |
| 19 | Instances/diagnostics, Read | `[entity:O<U>]` | `[behaviours,services,systems,reports]` as below |
| 20 | Invoke, Invoke | `[target:u8,entity:O<U>,concrete:T,fingerprint:T,method:T,arguments:B,timeout_ms:u32]` | `[result:B]`, deferred |
| 21 | CancelCall, Invoke | `[client_request_id:U]` | changed `bool` |
| 22 | Dispatch, server to Execute owner | same body as Invoke | `[result:B]` from owner |
| 23 | SubscribeQuery, Read | same body as Query | `[subscription:U,sequence:U,snapshot:QueryResult]` |
| 24 | SubscribeInstances, Read | `[]` | `[subscription:U,sequence:U,snapshot:Instances]` |
| 25 | Unsubscribe, Read | `[subscription:U]` | removed `bool` |
| 26 | SubscribeEvent, Read | `EventSource` as in [events.md](events.md) | `[subscription:U,sequence:U,[]]` |
| 27 | PublishEvent, Execute and current source ownership | `[source:EventSource,payload:B]` | `[]` |
| 28?32 | Stream credit/item/end/finish/cancel, owning invocation endpoints | See [streams.md](streams.md) | `[]` |

SchemaSources returns UTF-8 tokenized source with comments removed. It preserves
schema meaning and fingerprints; source formatting and comments are not reflected.
Clients compile the complete returned set and verify fingerprints. The existing
inline reflection limit applies. RegisterChecked validates the concrete package
fingerprint before creating execution ownership; operation 14 remains available
for older peers. New SDK clients require checked registration and do not silently
fall back when a server lacks operation 34. These additive operations retain
envelope version 1 and do not change the canonical reflection response at code 2.

Invoke/Dispatch arguments encode the ordered parameter tuple; results encode the
declared return type (empty tuple for no return). The world supplies reference context.
Target 0 is an attached concrete behaviour and requires an entity; target 1 is a
declared concrete service singleton and requires entity None. Interfaces are not
provider selectors. The fingerprint must match the concrete type's installed package.
Inherited functions are callable. Stream-bearing signatures use the transient call
profile and invocation-owned channels described in [streams.md](streams.md).
Timeout is positive and bounded by host configuration, measured from server receipt.

Dispatch IDs belong to the server's independent request space. Only the admitted
implementation session/world can complete an active call. An invalid completion
context closes the offending session; retired IDs are discarded. Framework failures
use Error `[code:T,message:T]`; IDL `result` values, including domain errors, use Reply.
Owner Error codes cannot forge host failures: they map to `implementation_error`.
Operation 101 is a CancelDispatch notification `[dispatch_id:U,reason:T]` sent directly
to the admitted owner. See [invocations](invocations.md) for cancellation and replacement.

Schema installation compiles 1..16 supplied IDL texts, including their complete exact
dependency set, then atomically installs validated compiler objects. It reads no client
filesystem paths and does not deserialize arbitrary canonical JSON as trusted metadata.
Identical packages are idempotent; conflicting fingerprints fail before installation.

GetComponent returns an opaque session-scoped revision handle for both present and
absent components. Expected None is an unconditional write/removal. Expected Some
requires a retained handle for that exact session/world/entity/type and then performs
the core revision comparison. Reconnect invalidates old handles. Storage is bounded
with FIFO eviction, so an evicted handle returns `revision_handle`; read again to obtain
one. A stale retained core token returns `revision_conflict`. Core absence-token rules
remain those in [mutations.md](mutations.md). No wire snapshot or transaction is implied.
There is currently no multi-operation batch endpoint; individual requests are serialized.

`Filter = [all:L<[kind:u8,id:T]>, any:L<[kind:u8,id:T]>, none:L<[kind:u8,id:T]>, entities:O<L<U>>]`.
Presence kinds are component 0, behaviour 1 and implemented interface 2. A missing
identity in a query restriction is simply absent. `Path = [steps:L<[relationship:T,
incoming:bool]>, target:Filter]`; false follows outgoing edges. Root entities appear
once, with optional cells in projection order. Each query observes one consistent
world read, materializes owned bounded response bytes and releases world access before
network I/O. Results exceeding limits fail rather than silently truncate. There are
no paging cursors; large scans require narrower queries or host limits. Subscriptions
retain bounded observations for changes, as described in [subscriptions.md](subscriptions.md).

Singleton kind is service 0 or system 1. Lifecycle action 0 inspects, 1 starts/resumes,
2 pauses and 3 stops; state is Inactive 0, Running 1, Paused 2. Report status is Pending
0, Ready 1 or Failed 2. Failed messages are limited to 4096 UTF-8 bytes. Registration
creates one transient owner per session/world, never an entity attachment or singleton.
It returns current lifecycle information so a new/reconnected plugin can acknowledge
readiness. A stale generation cannot acknowledge a newer lifecycle request. No operation
dispatches application code or schedules a system.

Instances optionally restricts behaviour inspection to one existing entity. Behaviour
rows are `[entity:U,concrete:T,availability:u8]`; service/system rows are
`[concrete:T,availability:u8]`. Availability is Unavailable 1 or Available 2 and remains
independent of lifecycle readiness. Reports are cooperative `[status:u8,message:T]`
diagnostics without public provider identities, not health/device-state guarantees.

Relationship action 0 adds and 1 removes the directed tuple; action 2 enumerates all
edges and ignores other fields (use `0,"",0`). Deleting an entity removes its incident
edges atomically, retaining references elsewhere. Instance removal still requires
unregistering any referencing concrete implementation first.

### Bounded metadata browsing

`BrowseRequest = [kind:u8,entity:O<U>,search:T,after:O<BrowseKey>,limit:u16]`,
`BrowseKey = [id:U,type:T]`, and
`BrowsePage = [exists:bool,rows:L<[id:U,type:T,status:u8,message:T]>,next:O<BrowseKey>]`.
Each page is a consistent read under the world lock. No retained world snapshot,
application component payload, authority token or server-side cursor is created.

| Kind | Entity restriction | Ordered key | Row status and message |
| --- | --- | --- | --- |
| 0 Entity | None | entity ID, empty type | 0, empty |
| 1 Behaviour | Optional exact entity | entity ID, exact concrete type | 1 unavailable or 2 available, empty |
| 2 Service | None | 0, exact concrete type | 1 unavailable or 2 available, empty |
| 3 System | None | 0, exact concrete type | 1 unavailable or 2 available, empty |
| 4 Component | Required exact entity | entity ID, exact attached component type | 0, empty |
| 5 Report | None | execution-local report identity, empty type | 0 pending, 1 ready or 2 failed, failure message |

Search is a UTF-8 string of at most 256 bytes. It matches a substring of the
decimal entity ID (kind 0), exact type ID (kinds 1–4), or report message (kind 5),
with ASCII case folding. An empty search matches everything. The selected entity
must be nonzero. Its absence is represented by `exists=false`, no rows and no
continuation; otherwise `exists=true`. Report identifiers order current diagnostics
within a world and confer no execution ownership or session authority.

Request limits are 1–128 rows; the configured result and response byte limits
can produce smaller pages. Each request examines at most 4,096 candidates plus a
lookahead. An empty or short page with `next` can occur under sparse filters;
continue using that exact exclusive ordered key. `None` means the range is exhausted.
Keys are positions, including deleted keys, and carry no authority. All operations
recheck the authenticated world and Read capability. Request a fresh first page
when changing filters or scope. A forward traversal advances strictly in key order;
concurrent insertions or reattachments behind its boundary are visible on a new
browse, and removals or availability updates affect later current reads. No fixed
membership or count across multiple pages is promised. A row that cannot fit fails
explicitly rather than disappearing from the scan.

SubscribeBrowse retains one bounded page for the original request and emits
notification 112, `[subscription:U,sequence:U,snapshot:BrowsePage]`, whenever its
rows, existence or continuation change. Apply each snapshot atomically. Use
Unsubscribe (25) before replacing the page subscription; the existing subscription
capacity, sequence, terminal (104), cancellation and disconnect rules apply.
General structural queries and their value projections retain their existing bounds.

## Notifications, teardown and resource bounds

Lifecycle target changes push operation 100 notifications with body
`[state:u8,generation:U]` to authorized Read/Execute sessions in that world. Same-target
idempotent operations do not emit another request. Per-connection readiness is reset
by the core. Pending/failed peers do not delay start. These are lifecycle notifications,
separate from reactive query subscriptions and application events.

QueryChanged (102), InstancesChanged (103), SubscriptionEnded (104) and ApplicationEvent (105) are
session/world-scoped subscription notifications. Their atomic snapshot, ordering,
cancellation, bounded queues and explicit resync rules are specified in
[subscriptions.md](subscriptions.md). [Application events](events.md) use distinct typed
payloads and an unrecoverable `event_gap` terminal instead of state resync.

Defaults are 1 MiB per assembled message/frame, 64 upgraded connections (including
unauthenticated handshakes), 64 hosted worlds, 16 queued outgoing envelopes,
256 revision handles per session, and 128 query/metadata rows. Calls have a global
limit of 256, 32 waiting calls per caller and 64 outstanding calls per callee. Hello's
max_pending advertises the caller limit. Cancelled work still consumes global/callee
capacity until acknowledgement or disconnect. Maximum call duration is 30 seconds,
cancellation grace 5 seconds and expiry polling 10 milliseconds by default.
The envelope/metadata decoder additionally bounds depth to 32, items to 32,768, arrays
to 4096 and strings to at most 256 KiB. Core query work remains bounded; encoded query,
reflection and instance payloads reserve half the message budget before cloning data.
Application inline values use the core codec with the configured message byte limit.

Handshake timeout is 5 seconds and each publish timeout is 10 seconds. NATS session
Pings default to one second; a matching Pong must arrive before the following interval
or the session is disconnected. Clients must keep driving their message reader/control
messages. These are transport liveness signals, not proof of plugin health or physical
shutdown. Configured intervals/timeouts must be positive and no longer than one hour.

No per-message task is spawned: each connection has independent reader/writer tasks.
State access is synchronous and released before queued output or application work.
Invoke queues a bounded dispatch and resumes reading immediately; replies can complete
out of order and notifications can precede operation acknowledgements. Clients must
correlate by direction, ID, world and operation. TCP/NATS flow control and
timeouts bound a stalled peer. State subscription queues end with explicit resync-required
on overflow; application event feeds end with an unrecoverable gap. A full shared output queue for ordinary replies, calls or lifecycle
notifications still disconnects the session and immediately releases its registrations.
There is no unbounded event history or automatic replay.

EOF, protocol failure, heartbeat/write timeout, task cancellation, queue overflow and
explicit server shutdown release every execution connection owned by the session.
Data, declarations and world lifecycle target survive. Reconnect authenticates again,
gets a fresh session identity and must explicitly register and acknowledge readiness.
Requests are never replayed automatically; if a connection dies after mutation but
before its reply, the change may have committed in memory. There is no exactly-once,
durability or cross-session retry guarantee.

Framework errors use kind 2 with body `[code:T,message:T]`, correlated to valid requests.
Messages are bounded to 1024 UTF-8 bytes. Codes distinguish authentication/version,
request ordering, authorization/world context, schema fingerprint, revision-handle and
revision-conflict errors, malformed payloads, result limits and core world failures.
IDL domain results belong to invocation Reply payloads and are not framework errors.

## Validation and continuation

`cargo test -p framework-runtime tests::network` uses an internal test-only WebSocket
harness for the version-1 operation envelopes. Independent SDK and inspector suites
exercise the production NATS transport with real brokers, including
schema/state/query round trips, exact fingerprints, lost-update prevention, raw browser
registration denial, Origin restrictions, cross-world attempts, reconnect ownership,
stale lifecycle reports, unsolicited notifications, atomic subscription/write races,
ordered membership/value changes, plugin-loss availability, cancellation/reconnect,
subscription admission and result limits, typed inherited events, event ownership and
lifecycle gating, event order/isolation/reconnect and deterministic event gaps,
typed input/output/duplex and nested streams, bounded credit and tiny-queue control
fairness, stream EOF/failure/cancellation/deadline/stop/disconnect,
heartbeat expiry, malformed/oversize
messages, connection limits and query/revision bounds. A deterministic stalled-queue
test verifies teardown preserves world data. Deterministic subscription tests hold
output full to verify bounded overflow, terminal resync and cancellation fences.
Envelope bytes are pinned independently.

The adapter exposes the operations listed above.
See [HTTP values](http-values.md), [durable blobs](blobs.md) and
[periodic persistence](persistence.md) for the corresponding runtime behavior.
SDK use and process configuration are documented in the SDK guides and [runtime guide](runtime.md).
Wire batch mutation and pagination
are not advertised; their extensions must preserve the established core consistency
contracts rather than silently adding transaction or retained-snapshot guarantees.
