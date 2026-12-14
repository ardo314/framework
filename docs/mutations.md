# Local mutation consistency and component revisions

This document describes the runtime's internal implementation. Rust snippets refer
to private app/test code, not an importable library API. Applications use the
[SDKs](rust-sdk.md) and [standalone executable](runtime.md).

World operations are synchronous. Each mutation requires exclusive `&mut World`
access, and each read uses immutable `&World` access. A host sharing a world between
threads must synchronize the full borrow, for example with `RwLock<WorldStore>`.
The core adds no internal lock, scheduler, fairness policy or arrival-order guarantee.
Concurrent mutations take effect in the order exclusive access is acquired.

Each individual mutation checks fallible preconditions before publishing changes.
A returned error leaves that operation's authoritative state unchanged. Entity
deletion removes its components, attachments, component revision metadata and both
relationship indices together. It fails before any changes if a live implementation
registration prevents deletion. No reader can observe half an edge or half a deletion.

A query, including all projected entities/columns and its pages, observes one local
world state. Its borrowed values remain stable until released. Several reads under
the same immutable borrow also observe that state; separate reads after releasing
access can observe newer data. Release read guards and borrowed results before
mutation, network transfers or application execution. No world mutation access may
be held while awaiting application execution.

## Conditional component updates

`component_with_revision` returns the current optional value and an opaque
`ComponentRevision` observed together. `compare_set_component` and
`compare_remove_component` accept that token. A stale token or a token for another
entity/type/world returns `Error::ComponentRevisionConflict` after normal handle
validation. Missing entities and foreign handles retain their ordinary typed errors.
On conflict, read again and let application logic decide whether to retry.

```rust
use crate::{Error, Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use std::collections::BTreeMap;

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let schemas = compile_packages(&[SchemaSource {
    name: "counter.framework",
    text: "package demo:state@1.0.0; component counter { value: u64 }",
}])?;
let mut store = WorldStore::new()?;
let id = store.create_world()?;
let world = store.world_mut(id)?;
world.install_packages(&schemas)?;
let entity = world.create_entity()?;
let counter = world.component_type("demo:state@1.0.0/counter")?;
let value = |n| Value::Record(BTreeMap::from([("value".into(), Value::U64(n))]));
let absent = world.component_with_revision(entity, &counter)?.revision;
world.compare_set_component(entity, &counter, &absent, value(1))?;
let observed = world.component_with_revision(entity, &counter)?.revision;
world.set_component(entity, &counter, value(2))?;
assert!(matches!(
    world.compare_set_component(entity, &counter, &observed, value(3)),
    Err(Error::ComponentRevisionConflict)
));
assert_eq!(world.component(entity, &counter)?, Some(&value(2)));
# Ok(())
# }
```

Every successful set advances the component revision, including identical-value
replacement and unconditional writes. Removing a present component advances revision
tracking. Removing an absent component is a no-op and preserves current tokens.
Invalid values and rejected writes preserve both values and tokens. Removing and
reattaching the same component never revives an old present token, even with identical
data. Deleting its entity makes all its tokens unusable; entity IDs are never reused.

Present component tokens survive changes to other components and entities. An absent
component token is conservatively invalidated by **any component change on the same
entity**, including a change to another type. Changes on another entity, relationships,
schema installation or execution availability do not invalidate it. Absence is an
observation suitable for create-if-absent, not a perpetual token asserting that the
component has never existed.

Tracking retains one checked `u64` world-local component-change counter, one counter
per live entity that has had component changes, and one revision per live component.
Removed components retain no per-type tombstone; entity deletion releases its metadata.
Memory is O(live entities + live components), independent of mutation history.
Counter exhaustion returns `Error::RevisionExhausted` before any state change; counters
never wrap. No-op absent removals and entity deletion still work at exhaustion.
Tokens have no persistence/wire format, global ordering API, change log or subscription
continuity guarantee. They cover component slots, not the entire world.

## Ordered component batches

`apply_component_batch` accepts owned `ComponentMutation::Set` and `Remove` operations.
Each can be unconditional (`expected: None`) or conditional (`Some(token)`). They
execute in input order under one exclusive borrow, with no reads interleaved.
Each later operation sees earlier writes, including revision advances. Thus a token
consumed by a set cannot authorize another set of the same slot later in that batch.

On success the method returns previous values in operation order. On the first error
it returns a boxed `ComponentBatchError` with the zero-based failed index, the typed
cause and previous values from completed operations. Earlier successes remain applied,
the failing operation changes nothing, and later operations are discarded. The final
state becomes readable when exclusive access is released. An empty batch succeeds.

This is a component-only convenience API, not a general transaction or rollback
facility. Schema, entity, relationship and execution operations retain their individual
methods. Inputs and returned previous values are owned; hosts must bound incoming
requests before constructing these vectors. No network decoder is introduced here.
Batch reads use query entity restrictions and projection columns, as described in
[queries.md](queries.md). Crash durability, protocol acknowledgement, reactive delivery
and cross-world transactions are outside these local guarantees.
