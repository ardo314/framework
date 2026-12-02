# Local world store

`framework-runtime-core` implements isolated in-memory worlds, identity-only entities,
per-world schema installation and validated whole-component replacement. It is an
internal runtime engine; the standalone server, network SDK and persistence are
separate milestone issues.

```rust
use std::collections::BTreeMap;
use framework_runtime_core::{Value, WorldStore};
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
a local identity in the requested world. IDs expose no wire or persistence format;
portable world identity, restoration and attachment generations remain unresolved.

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

This slice installs compiler objects, not arbitrary serialized JSON. Loading and
validating external artifacts belongs to subsequent protocol/persistence work.

## Dynamic values

`Value` is a Rust in-memory representation, independent of wire encoding and generated
application structs. Its variants distinguish exact numeric widths, Unicode scalars,
strings, records, enums, flags, variants, lists, tuples, options, results and references.
No implicit numeric or structural coercion occurs. Float values retain their Rust
IEEE representation, including non-finite values; their wire mappings remain open.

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

This implementation validates address shape and nominal contracts independently of
target instance existence or availability. It does not settle dangling-reference,
deletion, rebinding or blob-lifetime rules. Resolution and lifecycle behavior remain
in issues #5, #6 and #17. This keeps unavailable execution separate from stored state.

## Mutation and resource boundaries

Each `set_component` validates the complete candidate before inserting/replacing it
and returns the previous owned value. Invalid replacements leave both existing and
absent components unchanged. Partial field updates are not provided. Removing a
component leaves its entity and other data intact.

The API is synchronous and uses exclusive Rust borrows for mutations. It makes no
network acknowledgement, crash durability, general transaction, reactive revision
or distributed concurrency guarantee. Entity/world deletion is outside this slice.

Value validation uses an iterative work stack and one cursor per sequence rather
than enqueueing a path for every list element. `WorldLimits::max_value_depth` is a
configurable resource guard, defaulting to 128 with root depth zero. Named wrappers
and child values count toward the limit. Changing the guard does not change schema
identity. Future network decoders must bound input before constructing dynamic values;
this local API does not provide an untrusted byte decoder.

Structured framework errors distinguish missing worlds/entities/types, wrong kinds,
world mismatch, schema conflicts and invalid values. Value errors include a path
such as `$["values"][1]` and a typed reason. Application domain errors are separate.
