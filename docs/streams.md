# Typed invocation streams

Streams are transient, single-producer/single-consumer typed channels within one
method invocation. Arguments create caller-produced streams; results create
implementation-produced streams. Multiple channels, both directions, can progress
independently. Stream nodes can appear through aliases, records, variants, lists,
options and results. A stream item can introduce further typed streams.

They are distinct from an ordinary large finite value or a durable blob. Components,
events, exports and the ordinary value codec cannot store live channels. The runtime
owns routing and validates items; no application execution awaits under its state lock.

## Transient value boundary and identity

`World::call_value_codec` is an explicit transient call profile, separate from
`World::value_codec`. It retains the existing schema-directed CBOR mapping except that
a schema `stream<T>` node encodes a nonzero unsigned 64-bit producer-local handle.
The dynamic value at that node is `Value::U64`. The schema distinguishes a handle from
an ordinary integer. `decode` returns `CallValue`, containing the decoded value and
each introduced `StreamValue { id, element }`. No stream routing is registered by the
codec itself; the transport validates and atomically registers all returned handles.
`with_stream_limit` bounds declarations before cloning their element schemas.

The transport channel key is `[dispatch:u64, producer:u8, handle:u64]`. Producer 0 is
the caller, producer 1 the admitted implementation. A handle belongs to that invocation,
producer and world/session pair; it is not portable, persistent, resumable, or usable
in another call. Caller handle 1 and callee handle 1 are distinct. Within one producer
namespace each handle is introduced once, including after retirement. Duplicate handle
occurrences in a value are rejected. Forward items through a new channel instead of
reusing a channel handle across invocations.

Stream-bearing methods use the existing Invoke/Dispatch envelopes. Ordinary inline
arguments/results retain their mapping. Before dispatch, all input declarations are
validated together with schema fingerprints, invocation permission, concrete ownership,
world lifecycle/readiness and resource limits. Result declarations are accepted only
from that admitted implementation. A nested handle introduced by an item belongs to
the item's producer and the same invocation; closing its parent does not close it.

## Wire operations

Notation: `Key` is the channel key above; `U` is u64; `B` is bytes. Stream requests use
the session's ordinary increasing client request IDs and an authorized world. Replies
are `[]` on success or the usual framework Error. Stream notifications use ID zero.

| Code | Request | Body | Meaning |
| --- | --- | --- | --- |
| 28 | StreamCredit, consumer only | `[Key,count:U]` | Grants positive additional item credit |
| 29 | StreamItem, producer only | `[Key,sequence:U,value:B]` | Sends exactly the next item within credit |
| 30 | StreamEnd, producer only | `[Key,sequence:U,failure:option<text>]` | Ordered EOF or producer failure |
| 31 | StreamFinish, consumer only | `[Key]` | Acknowledges consuming the delivered EOF |
| 32 | StreamCancel, either endpoint | `[Key]` | Cancels the entire owning invocation |

| Code | Server notification | Body |
| --- | --- | --- |
| 106 | StreamScope | `[client_request:U,dispatch:U,local_role:u8]` |
| 107 | StreamOpen | `[Key,local_role:u8,max_item_bytes:u32,max_credit:u16]` |
| 108 | StreamCredited | `[Key,cumulative_granted:U]` |
| 109 | StreamData | `[Key,sequence:U,value:B]` |
| 110 | StreamEof | `[Key,sequence:U,failure:option<text>]` |
| 111 | StreamScopeEnd | `[dispatch:U,local_role:u8,reason:text]` |

StreamScope is queued before the corresponding dispatch/open notifications. For caller
role 0 it identifies the original Invoke request, so input can flow before the method
returns. For callee role 1, `client_request` is zero. StreamOpen supplies local role,
byte cap and credit window; the element schema comes from the shared method/item schema.
No client claims can change its type or ownership.

Credits are counted in items, with an independent maximum encoded byte size per item.
The receiver may grant only enough credit to keep outstanding items within the window.
The runtime checks and consumes one credit for each accepted item. StreamCredited uses
a cumulative counter so queued credit notifications can be coalesced without increasing
the window. Credit, sequence and handle counters never wrap.

The first item has sequence one; no gaps, duplicates, reordering or automatic retries
are accepted. End uses the next sequence after the last item and needs no data credit.
It is queued after all preceding data. The receiver acknowledges EOF only after consuming
those items. Failure text is limited to 256 UTF-8 bytes; application domain errors can
instead use an IDL `result` element type. A producer failure ends that channel after
its already accepted items; it does not fabricate a second method result.

## Backpressure, fairness and lifetime

Receivers grant credit; a sender waits when credit is exhausted. No accepted items
are silently dropped to accommodate a slow receiver. Server queues are bounded by
the granted window plus one ordered EOF, and do not await socket/application I/O under
world access. Forwarding visits channels in rotating order and reserves shared output
capacity for control traffic when the output queue has more than one slot.

The Rust peer reads/writes independently of application futures. Its stream queues are
separate from method-dispatch notifications; stream, control and invocation request
capacities are bounded separately. Deferred stream/control writes receive request IDs
only when actually queued to the socket, preserving session request order. The peer
replenishes credit when the application pulls an item, not when it finishes processing
that item. It can buffer only its granted window plus one EOF. Local capacity failures
remain explicit; a socket/shared-output failure ends the connection and its streams.

Default server limits are 256 active channels, 16 total introduced handles per invocation,
eight outstanding items per channel and 64 KiB per encoded item (also clamped to half
the message limit). Items additionally use depth 64, 32,768 codec items and arrays of at
most 4,096 entries. Retired IDs count toward the invocation's handle limit. Limits are
configured with `max_streams`, `streams_per_call`, `stream_window` and
`max_stream_item_bytes`. Method metadata inspection has a separate bounded work guard.

Streams remain bound to the concrete sessions that admitted the invocation. Unregister
blocks new calls while admitted streams can finish on the still-connected owner;
replacement registrations do not inherit them. Pause permits existing streams, including
their nested channels, to finish, while new invocations remain blocked. Stop, explicit
invocation/stream cancellation, deadline and either participant disconnect abort the
scope, release routes and signal both peers. Cancellation is cooperative signalling,
not evidence that application code or a device physically stopped.

A method result can arrive while streams are still open. Its invocation slot and original
deadline remain until the result is delivered and every channel's EOF is acknowledged,
or the scope is aborted. There is no separate renewed deadline for returned or nested
channels. The normal call duration default is 30 seconds; long-lived streams must use
an explicitly permitted duration. A callee that has already returned acknowledges
cancellation through its peer driver; a still-running handler retains the existing
cooperative acknowledgement/grace rules. Late results/items cannot revive a retired scope.

No stream replay, reconnection resume, stored stream identity, exactly-once side-effect
guarantee or hard real-time latency is claimed. On interruption, start a new invocation
if the application chooses; the runtime does not reroute/retry it. Nested method calls
remain independent invocations, as in the ordinary invocation cancellation contract.

## SDK stream endpoints

Applications use stream endpoints through the independent SDKs. See the
[Rust SDK](rust-sdk.md), [Python SDK](python-sdk.md) and
[TypeScript SDK](typescript-sdk.md) guides for registration, typed items,
credit, cancellation and nested streams. Runtime-owned transport peers are private
test support, not an application API.
