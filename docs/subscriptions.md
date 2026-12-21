# Reactive queries and instance subscriptions

The NATS adapter provides bounded live observations of hosted worlds. These
are runtime notifications, separate from typed application events. Both subscription
operations require Read and an authorized world; browsers can subscribe.
[Application event feeds](events.md) share subscription admission, queues and cancellation
but use live payloads and unrecoverable gaps rather than state resync.

`SubscribeQuery` (23) accepts the same body as Query (9), with the same structural
filters, exact fingerprinted component columns and directed relationship paths.
Its reply is `[subscription:u64, sequence:u64, snapshot:QueryResult]`. The ID is the
subscription request ID, scoped to this session and world. Sequence starts at zero.
`QueryResult` is `[columns, rows]`, exactly as for Query. Rows contain the entity ID
and optional encoded component values in column order. Duplicate projection columns
remain present; entity identities appear once, sorted in ascending order.

Snapshot capture, subscription registration, and queuing the initial reply happen
under the same state lock as mutation and publication. A mutation is either included
in the initial snapshot or observed afterwards. A change notification for a subscription
cannot precede its initial reply. World access is released before socket I/O.

QueryChanged (102) is a notification with envelope ID zero and body:

`[subscription:u64, sequence:u64, added:rows, removed:list<u64>, updated:rows]`

Each accepted change increments that subscription's sequence by one. Sequences are
execution-local observation counters, not world revisions, persistence tokens or replay
cursors. Apply each notification as one change: remove departed identities, insert
added rows, then replace updated rows. Each category is ordered by entity ID. An entity
appears in only one category per notification. Added and updated rows contain complete
projection tuples, including missing cells. Removing a projected component can update
a cell to None without changing membership; if the filter requires that component,
it instead removes the entity. Changes to path endpoints and edges can change root
membership even when the root itself was untouched.

Only changes in membership or encoded projected values produce QueryChanged.
An identical encoded value does not produce a value notification, even if a component
revision changed. Unprojected values do not produce value notifications. Matching
unavailable behaviour attachments remain members when implementations disconnect.

`SubscribeInstances` (24) takes `[]` and replies with
`[subscription:u64, sequence:0, snapshot:Instances]`. It observes the whole world,
using the same `[behaviours,services,systems,reports]` layout as Instances (19).
InstancesChanged (103) has body `[subscription:u64, sequence:u64, snapshot:Instances]`
and replaces the previous instance observation in full. Attachment/singleton existence,
registration/unregistration/disconnection, and lifecycle reports can change it.
Availability remains distinct from structural query membership and lifecycle readiness;
registration does not imply a ready plugin, and disconnect does not erase declarations.
The lifecycle target itself remains the separate operation-100 notification.

Subscriptions are independent: there is no shared sequence or cross-feed transaction.
Code needing a current consistent read can issue Query or Instances again.

SubscribeBrowse (38) retains just one bounded metadata page using the request and
keyset contract in [protocol.md](protocol.md#bounded-metadata-browsing). BrowseChanged
(112) sends `[subscription:u64, sequence:u64, snapshot:BrowsePage]` whenever the
current page changes. The next key may move as the page changes; use the current
key to navigate and unsubscribe the old page. No full result or replay history is
retained. A selected entity's deletion yields an explicit `exists=false` page.

## Bounds, cancellation and recovery

Defaults admit at most 256 subscriptions globally and 16 per session across query,
instance and application event feeds. A pending terminal
notification still occupies a slot. Initial snapshot or admission failures return a
framework Error and create no subscription. Query result/work, metadata and frame limits
are the same as for ordinary queries. Each subscription retains one bounded observation
and at most eight pending change frames, plus the shared session output queue (default
16). All limits are configurable through `ServerConfig`. No task or unbounded history
is created per subscription.

The initial implementation reevaluates active observations in the affected world
synchronously after each state operation that can change them, and after execution
connection teardown. Matching and encoding have resource guards. This is a simple
bounded implementation, not an incremental query index or a throughput guarantee.
Reads and method traffic do not rescan subscriptions. Application state mutations use
the existing world operations; application execution never holds the state lock.

If the pending queue overflows, the adapter releases the retained observation and
unsent changes, then queues one SubscriptionEnded (104) notification:

`[subscription:u64, sequence:u64, code:text, cause:text]`

The code is `resync_required`; cause is `slow_consumer` or `observation_limit`.
The latter includes a result, work, encoding, frame or sequence limit encountered
after subscription creation. The terminal counter can skip discarded changes; it is
not a change to apply. Discard the local observation and create a fresh subscription
for a new atomic snapshot. A terminal is retained until queued to the session output,
then the subscription slot is released. Already queued frames can precede the terminal;
no changes follow it. Socket failure or shared output failure can instead end the
session, which invalidates every observation and requires the same fresh-snapshot recovery.

`Unsubscribe` (25) takes `[subscription:u64]` and returns a bool indicating whether
a subscription in this exact session/world was removed. It discards unsent updates;
already queued frames can arrive before the cancellation reply. No notification for
the cancelled subscription follows a successful cancellation acknowledgement.
Repeated cancellation returns false. Other sessions cannot cancel the owner's feed.

Disconnect removes subscriptions, pending updates and observations. Reconnect does not
restore subscriptions, replay changes or resume old counters. Authenticate and subscribe
again. Numeric IDs can recur in a different session and must never be treated as portable
handles. Dropping or timing out a local request wait does not cancel a subscription:
cancel explicitly by its request ID, or close the session if its outcome is uncertain.

The low-level Rust `Peer` exposes these operations through `request` and delivers
notifications through `PeerEvent::Notification`; callers decode bodies with the public
`protocol::subscription_snapshot_type`, `query_changed_type`, `instances_type` and
`subscription_ended_type` descriptors. Its bounded event queue can close a locally
stalled peer; that also requires fresh subscriptions. Generated SDK conveniences remain
in their SDK issues.
