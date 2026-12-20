# Local world store

This document describes the runtime's internal implementation. Rust snippets refer
to private app/test code, not an importable library API. Applications use the
[SDKs](rust-sdk.md) and [standalone executable](runtime.md).

`framework-runtime` implements isolated in-memory worlds, entities with optional persistent keys,
per-world schema installation, validated whole-component replacement, persistent
executable declarations, typed relationships, reference resolution and transient
registration availability. It is an internal runtime engine with
[versioned checkpoints and recovery](persistence.md). The standalone runtime
application owns this implementation; SDKs communicate through the public protocol.

A keyed entity is resolved or created atomically with an application-supplied
key. Keys are exact world-scoped UTF-8 strings of at most 256 bytes with no control
characters. An explicit existing entity can be adopted if the key and entity are
unbound, or if both already refer to each other. Key bindings survive checkpoints
and clones and are released when the entity is deleted.

```rust
use std::collections::BTreeMap;
use crate::{Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let schemas = compile_packages(&[SchemaSource {
    name: "counter.framework",
    text: "package demo:state@1.0.0; component counter { value: u64 }",
}])?;
let mut store = WorldStore::new()?;
let world_id = store.create_world()?;
let world = store.world_mut(world_id)?;
world.install_packages(&schemas)?;
let counter = world.component_type("demo:state@1.0.0/counter")?;
let entity = world.create_entity()?;
assert_eq!(world.components(entity)?.count(), 0);
world.set_component(entity, &counter, Value::Record(BTreeMap::from([
    ("value".into(), Value::U64(7)),
])))?;
assert_eq!(world.components(entity)?.count(), 1);
assert!(world.remove_component(entity, &counter)?.is_some());
# Ok(())
# }
```

## Identity and isolation

The v0.1 implementation uses opaque execution-local `WorldId` values containing a
unique store scope and a checked monotonic world counter. `EntityId` is a checked
monotonic counter local to its world. Counters never wrap or reuse identities in the
current lifetime. Two worlds can contain equal local entity IDs without aliasing.
Store identities also remain distinct when stores are constructed concurrently.

`EntityHandle` and `ComponentType` carry their world context. Reads, writes, removals
and reference constructors reject handles belonging to another world, even when both
worlds have installed identical schemas. `world.entity(local_id)` explicitly resolves
a local identity in the requested world. The [value profile](value-encoding.md) encodes
local entity IDs with an explicit external world context. Checkpoints preserve world
order and local entity high-water marks while recovery creates a fresh store identity.
Globally portable world identity remains separate from these execution-local handles.
Behaviour/service
addresses deliberately identify their concrete type and containing entity/world
without an attachment generation: removing and re-adding the same concrete
declaration makes old references resolve again. Deleted entity IDs are never reused.

Each new entity has no implicit name, transform, tags or other application data.
Its component map enforces zero or one value per exact concrete component identity.
Different package versions are distinct types and can coexist on the same entity.

## Schema installation

`install_packages` accepts a validated `CompiledPackages` object from the schema
compiler, including its dependencies. The registry is world-scoped. Installation
does not create entities, behaviours, services, systems or execution registrations.
All declaration kinds remain inspectable through metadata lookups.

Reinstalling identical fingerprints is idempotent and preserves existing handles
and component values. An exact identity with a different fingerprint rejects the
entire incoming bundle before any new package or type is published. There is no
automatic version substitution or data migration. Metadata is immutable and shared
through internal `Arc` references; mutable application data is not shared across worlds.

Installation requires compiler objects. Recovery recompiles stored source and checks
exact fingerprints before installing packages; arbitrary serialized metadata cannot
bypass compiler validation.

## Dynamic values

`Value` is a Rust in-memory representation, independent of wire encoding and generated
application structs. Its variants distinguish exact numeric widths, Unicode scalars,
strings, records, enums, flags, variants, lists, tuples, options, results and references.
No implicit numeric or structural coercion occurs. Float values retain their Rust
IEEE representation, including non-finite values. The [CBOR value profile](value-encoding.md)
preserves float width and signed zero while normalizing NaNs at the encoding boundary.

The component's concrete type is selected by its validated `ComponentType` handle.
Its top-level value must be a `Value::Record` containing exactly the declared fields.
Named field types require `Value::Named` wrappers carrying their exact type ID, even
for aliases. The wrapped body then uses the corresponding record/enum/flags/variant
or aliased representation. Thus equal layouts with different nominal IDs are not
interchangeable.

Records use maps with unique keys; flags use sets of enabled names. Unknown/missing
fields, unknown cases, wrong tuple arity, wrong arm payloads and mismatched element
types are rejected. Unit result arms use `None` payloads; an empty tuple is a separate
value. Streams have no persistent `Value` representation.

`Value::Bytes(Vec<u8>)` provides packed ordinary `list<u8>` data without a dynamic
enum per byte. A normal list of `Value::U8` is also accepted. These are in-memory
representations of the same schema type; representation equality does not normalize
them. Packed bytes remain distinct from `Value::Blob`, which holds a content reference.
Writes move values into state; reads borrow immutable values without cloning payloads.

## Executable declarations and registrations

`attach_behaviour(entity, concrete_type)` explicitly creates a persistent concrete
attachment from an installed behaviour schema, without requiring any components or
execution registration. Each entity has at most one attachment per exact concrete
type; repeated attachment returns the same address. `behaviours` lists attachments,
and `behaviours_implementing` returns every attachment implementing an exact interface,
including inherited contracts. Discovery does not select an implementation.
`detach_behaviour(address)` removes an attachment after its concrete implementation
has been unregistered. Here,
"persistent" means world state independent of plugin lifetime. Opt-in checkpoints
also retain these declarations on disk, independently of implementation registrations.

`declare_service(concrete_type)` and `declare_system(concrete_type)` explicitly add
world singletons with the same idempotent semantics. `services` and `systems` list
them independently of running implementations. `services_implementing` discovers
all declared services implementing an exact interface, including inherited contracts.
Installing schemas or constructing addresses does not create these declarations.

`executable_type` resolves an installed behaviour, service or system into a world-bound
handle. Interfaces are abstract contracts and cannot register implementations.
`connect_execution` creates a transient world-local registration owner.
`register_implementation(connection, type)` registers one concrete type for that world.
A behaviour registration applies to all current and future attachments of that exact
type and can precede attachment. A service or system must be declared before it can
register execution. Registration never creates persistent declarations.

There is currently at most one live registration per exact concrete type per world.
Any second registration, even by the same connection, returns
`ImplementationAlreadyRegistered` and preserves the current owner. Multiple
registrations of the same type are reserved for future horizontal scaling; balancing,
replicas and failover are deferred. Different concrete types implementing the same
interface register independently. No provider is selected automatically.

`behaviour_status`, `service_status` and `system_status` distinguish `Absent`,
`Unavailable` and `Available`. Available means the declaration exists and its concrete
type is registered; it does not promise health, lifecycle readiness or invocation
success. `implementation_owner` inspects registration separately from instance existence.
`disconnect_execution` invalidates that owner and removes only its registrations,
preserving entities, component values/references, attachments and singleton declarations.
Reconnect creates a fresh owner; registering the same concrete type restores availability.
Disconnected owners cannot register again, and a delayed repeated disconnect cannot
revoke the replacement owner.

`unregister_implementation(connection, type)` releases only that connection's
registration while keeping the connection and declarations. An owner cannot remove
another owner's registration. `remove_service` and `remove_system` remove the world
singleton declaration; like behaviour detachment, removal fails with
`DeclarationInUse` while an implementation of that concrete type is registered.
No operation implicitly stops execution or rewrites stored references. Unregister
the implementation (or disconnect its owner) first. Repeating a removal returns false
when the declaration is already absent.

```rust
use crate::{InstanceStatus, WorldStore};
use framework_schema::{SchemaSource, compile_packages};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let schemas = compile_packages(&[SchemaSource {
    name: "sensor.framework",
    text: "package demo:sensors@1.0.0; interface sensor; behaviour simulated implements sensor; service storage; system movement;",
}])?;
let mut store = WorldStore::new()?;
let world_id = store.create_world()?;
let world = store.world_mut(world_id)?;
world.install_packages(&schemas)?;
let entity = world.create_entity()?;
let behaviour = world.attach_behaviour(entity, "demo:sensors@1.0.0/simulated")?;
world.declare_service("demo:sensors@1.0.0/storage")?;
world.declare_system("demo:sensors@1.0.0/movement")?;
assert_eq!(world.behaviour_status(&behaviour)?, InstanceStatus::Unavailable);
let concrete = world.executable_type(behaviour.concrete_type())?;
let connection = world.connect_execution()?;
world.register_implementation(connection, &concrete)?;
assert_eq!(world.behaviour_status(&behaviour)?, InstanceStatus::Available);
world.disconnect_execution(connection)?;
assert_eq!(world.behaviours(entity)?.count(), 1);
assert_eq!(world.behaviour_status(&behaviour)?, InstanceStatus::Unavailable);
# Ok(())
# }
```

These are local engine operations. The [NATS adapter](protocol.md) invokes
disconnect on session loss; dropping a copied core connection handle does not do so.
The core itself owns no callbacks, network sessions, health probes or dispatch.
Invocation routing is issue #12. The local [lifecycle API](lifecycle.md) separates
registration from execution permission: new worlds are inactive, start is immediate,
and ready plugins can execute independently. Systems are declared/registered but
not scheduled by the runtime. These local method names remain provisional SDK APIs.

## References

Entity, behaviour, service and blob values carry world context. Validation checks
locality throughout nested containers and named values. Callable addresses identify
one concrete type; interface-typed fields require that type to implement the exact
contract, including transitive inheritance. No implementation is selected automatically.

Reference constructors do not resolve functionality. A behaviour address requires an
existing local entity and an installed concrete behaviour schema; a service address
requires its concrete service schema. These operations do not create an attachment or
singleton. Blob references bind uninterpreted backend keys to the world without
creating content or choosing a blob storage/key format.

Value validation checks address shape, world locality and exact nominal contracts
independently of target existence or availability. It permits dangling addresses and
never selects another concrete implementation. References in nested lists/options,
records and aliases follow the same rules.

`resolve_entity` checks the entity's world and current existence. `resolve_behaviour`
and `resolve_service` return the current registration owner of that exact concrete
address, without invoking code. They distinguish `InstanceNotDeclared` from
`ImplementationUnavailable`. A reference to a deleted entity reports `EntityNotFound`.
These errors leave stored values unchanged. Reattaching/re-declaring the same concrete
type restores the target of an old address; registering execution makes it available.
Another concrete type, package version or newly allocated entity is a different target.
Blob resolution/lifetime remains issue #17 work; invocation dispatch remains #12.

## Relationships and entity deletion

`relationship_type` resolves an installed relationship schema into a world-bound
handle. Relationships are directed and unique by `(source, exact type, target)`;
`add_relationship` returns false for an existing tuple. They have no payload or
separate edge identity. Multiple incoming/outgoing targets, cycles and self-edges
are allowed. Applications enforce hierarchy/cardinality rules and keep additional
data in components. Endpoints must exist in the same world as the type handle.

`relationships` lists the world's edges. `relationship_targets` and
`relationship_sources` read one hop for an exact type, using indices in both directions.
`remove_relationship` removes only the named tuple and returns false if absent;
it leaves entities, their data and other edges intact. Structural queries can follow
explicit bounded paths and project component tuples; see [queries.md](queries.md).
Unlimited recursive traversal is not implemented.

`delete_entity` removes its components, behaviour attachments and all relationships
to/from it, including self-edges. If any attached concrete behaviour still has a
registered implementation, deletion fails with `DeclarationInUse` before changing
any data or either relationship index. Missing/foreign handles likewise fail before
mutation. Deletion is one synchronous operation under an exclusive world borrow;
it is not a general transaction or durability guarantee.

Other entities and references stored in their components remain unchanged. Such
references report a missing target on resolution, and can still be inspected or
stored as data. Deletion does not cascade through ordinary reference fields or
relationship targets. A newly created entity receives a fresh ID. World-local IDs
and exact type identities permit explicit reconstruction in another world, but an
old world's handles cannot be reused there. Export/clone/remapping APIs remain #19.

```rust
use crate::{Error, WorldStore};
use framework_schema::{SchemaSource, compile_packages};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let schemas = compile_packages(&[SchemaSource {
    name: "graph.framework",
    text: "package demo:graph@1.0.0; relationship part-of;",
}])?;
let mut store = WorldStore::new()?;
let world_id = store.create_world()?;
let world = store.world_mut(world_id)?;
world.install_packages(&schemas)?;
let wheel = world.create_entity()?;
let car = world.create_entity()?;
let part_of = world.relationship_type("demo:graph@1.0.0/part-of")?;
assert!(world.add_relationship(wheel, &part_of, car)?);
assert!(!world.add_relationship(wheel, &part_of, car)?);
assert_eq!(world.relationship_targets(wheel, &part_of)?.collect::<Vec<_>>(), [car]);
world.delete_entity(car)?;
assert_eq!(world.relationship_targets(wheel, &part_of)?.count(), 0);
assert!(matches!(world.resolve_entity(car), Err(Error::EntityNotFound { .. })));
# Ok(())
# }
```

## Mutation and resource boundaries

Each `set_component` validates the complete candidate before inserting/replacing it
and returns the previous owned value. Invalid replacements leave both existing and
absent components unchanged. Partial field updates are not provided. Removing a
component leaves its entity and other data intact.

The API is synchronous and uses exclusive Rust borrows for mutations. Individual
mutations publish their changes together; queries and batch reads observe one
consistent local state. Component revision checks prevent stale updates, and ordered
component batches retain earlier successes on failure. See [mutations.md](mutations.md)
for the exact consistency, token lifetime and batch rules. Network acknowledgements,
crash durability, general transactions, subscriptions and distributed concurrency
remain separate work. World deletion is outside this slice.

Value validation uses an iterative work stack and one cursor per sequence rather
than enqueueing a path for every list element. `WorldLimits::max_value_depth` is a
configurable resource guard, defaulting to 128 with root depth zero. Named wrappers
and child values count toward the limit. Changing the guard does not change schema
identity. Future network decoders must bound input before constructing dynamic values;
this local API does not provide an untrusted byte decoder.

Structured framework errors distinguish missing worlds/entities/types, wrong kinds,
world mismatch, schema conflicts and invalid values. Value errors include a path
such as `$["values"][1]` and a typed reason. Application domain errors are separate.
