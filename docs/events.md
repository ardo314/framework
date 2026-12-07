# Typed application events

Application events are declared in IDL interfaces, behaviours and services. They carry
small typed values from a concrete instance. Query membership, component changes,
registration availability and lifecycle targets remain separate runtime notifications.
Publishing an event does not mutate world data or create an attachment or singleton.

The protocol uses these operations in an authorized world:

| Code | Operation and capability | Request body | Reply/notification body |
| --- | --- | --- | --- |
| 26 | SubscribeEvent, Read | `EventSource` | `[subscription:u64, sequence:0, []]` |
| 27 | PublishEvent, Execute plus current ownership | `[source:EventSource, payload:bytes]` | `[]` |
| 105 | ApplicationEvent, server notification | — | `[subscription:u64, sequence:u64, payload:bytes]` |

`EventSource` is `[target:u8, entity:option<u64>, concrete:text, fingerprint:text,
contract:text, contract_fingerprint:text, event:text]`. Target 0 is an entity's exact
concrete behaviour attachment and requires an entity ID. Target 1 is an exact service
singleton and requires entity None. Systems and abstract interfaces are not event
sources. A selected contract is the concrete type itself or one of its inherited
interfaces; its event can be inherited further. Both package fingerprints must match
the exact installed concrete and contract packages.

The runtime resolves inherited events to their original declaration, including diamonds.
A subscriber using an interface and a publisher using a concrete view of the same event
therefore match. Contract views do not select an implementation or subscribe to all
implementing instances. Each subscription selects one concrete instance and event.
Unrelated contracts and function members used as events are rejected.

The payload bytes use the existing schema-directed CBOR profile for the declared event
payload type, with this explicit world supplying reference context. The server validates
the entire value, including exact types, bounds, reference kinds and trailing bytes,
before publication. Wrong schemas, malformed payloads and unauthorized publications
emit no application event and do not consume subscriber sequence numbers.

## Ownership and lifecycle

Only the currently registered implementation owner can publish for an existing source
instance. Execute alone is insufficient: another native session, an old unregistered
owner, or an owner in another world cannot publish. Browser sessions can subscribe with
Read but cannot obtain Execute or publish, including through raw protocol messages.

Publication is admitted only while the world is Running and its current owner has
reported Ready for the current lifecycle generation. Pause and stop reject new
publications. This check also applies to an event produced by a method that was admitted
before pause; finishing that method does not authorize a new paused-world publication.
Starting/resuming and reconnecting use the existing readiness fencing rules.

Subscriptions are reads and can start while the world is inactive/paused or the
implementation is unavailable, provided the persistent instance exists. They survive
unregister, disconnect and owner replacement. Already accepted queued events retain
their order across replacement; lifecycle changes do not retract them. Availability
changes do not manufacture application events. Inspect them through SubscribeInstances.

Existing subscriptions follow the same world-local address if an attachment/singleton
is removed and later restored. New subscriptions to an absent instance fail. Deleting
an entity leaves its old-address feed dormant; it does not bind to a different entity.
Use the query/instance feeds to observe existence and cancel unwanted subscriptions.

## Live delivery, bounds and gaps

Events are live-only with no replay, durable storage or retry. Subscribe acknowledgement
and registration share the publication lock: events accepted before registration are
not retained for that subscriber, and later notifications cannot precede its acknowledgement.
The subscription ID is its creation request ID, scoped to the current session/world.

Accepted events are queued in server acceptance order per subscription. The first
notification has sequence one, and each subsequent event increments it, even for an
identical payload. Sequences are neither world revisions nor replay cursors. Concurrent
publishers/application tasks must not infer application creation order from server
acceptance order. Separate subscriptions have independent counters and delivery queues.
A publication acknowledgement confirms validation and routing in memory, even when no
subscribers exist; it does not confirm that a consumer processed an event.

The default encoded event payload limit is 16 KiB, configurable with `max_event_bytes`
up to 256 KiB and clamped to half `max_message_bytes`. The codec additionally limits
arrays to 4,096 entries, items to 32,768 and nesting to the existing codec default of 64.
Metadata, complete frame and schema traversal guards also apply. Large typed values,
streams and blobs use their own APIs, not event payloads.

Events share admission and queue bounds with query/instance subscriptions: by default
256 subscriptions globally, 16 per session and eight pending frames per subscription,
plus the bounded shared session output queue. There is no task or retained event history
per subscription. A stalled subscriber does not block publication or other subscribers.

If an event feed exceeds its pending queue or delivery/sequence limits, its unsent events
and source observation are released. It retains one SubscriptionEnded (104) terminal
notification with body `[subscription:u64, sequence:u64, code:text, cause:text]`.
The code is `event_gap`, with cause `slow_consumer` or `observation_limit`. Its counter
can skip discarded events and does not wrap on exhaustion. No application events follow
that terminal. The slot is released once the terminal reaches the shared output queue.

Missed events are unrecoverable. A new subscription receives future events only; a
fresh state query may help application-specific recovery but cannot replay events.
Socket/shared-output failure can instead end the session; clients must treat disconnect
as loss of event continuity. Reconnect authenticates and subscribes again with no replay.

Unsubscribe (25) cancels event feeds using the same session/world-scoped ID and reply
fence as state subscriptions. It discards unsent frames; already queued notifications
can precede the reply, and no notification for that feed follows a successful cancellation
acknowledgement. Subscriber disconnect releases its feeds and queues. Local request
timeout/drop does not implicitly cancel a subscription; cancel by request ID or close
the uncertain session.

## Low-level Rust use

`EventSource::value` and `protocol::event_source_type` construct SubscribeEvent bodies.
`protocol::publish_event_type` describes publication, and
`protocol::event_notification_type` decodes ApplicationEvent bodies delivered through
`PeerEvent::Notification`. `EventSource::encode_payload` / `decode_payload` use an
explicit local world and `EncodingLimits`; the server independently enforces its event
limit and ownership policy. `payload_type` checks schema identity only, not instance
existence or publication permission. Existing generated event metadata supplies the
contract, event name and payload type; generated SDK conveniences remain in #20–#22.
