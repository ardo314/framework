# Rust binding generation

The compiler emits dependency-free Rust from a validated package set. This implements
[issue 3](https://github.com/ardo314/framework/issues/3). The separate
`generate-rust-sdk` mode adds remote clients, value conversion and native stateless
dispatch using `framework-sdk`; see [the Rust SDK guide](rust-sdk.md). The contract
and representation descriptions below apply to dependency-free `generate-rust`.

```sh
cargo run -p framework-schema -- generate-rust examples/schemas/sensors.framework --output bindings.rs
```

Supply dependencies as additional input paths, exactly as with `link`. The library
entry point is `generate_rust(&CompiledPackages) -> String`. Generated output is valid
on Rust 1.85 and later and requires only the standard library. The generator does not
invoke a formatter or compiler. Consumers may run `rustfmt --edition 2024 bindings.rs`.

Include one generated package set at crate root or in a public module:

```rust
pub mod generated {
    include!("bindings.rs");
}
```

## Modules and nominal identity

Each exact package version gets its own module, for example
`examples_sensors_v1_0_0`. Each schema declaration has a nested snake-case module.
Interfaces, behaviours, services, systems and relationships expose a `Type` marker;
components expose a `Value` struct. Package-level named values use UpperCamelCase within their declaration modules, for example `color::Color`.

Every marker, component, named value and event marker implements the generated
`__framework::SchemaType` contract. Its inherent `TYPE_ID` is the exact nominal
schema ID, while `PACKAGE_FINGERPRINT` identifies the package definition. The
containing package also exports `PACKAGE_ID` and `PACKAGE_FINGERPRINT`.

Renaming for Rust never changes nominal IDs. Rust keywords use raw identifiers,
except `self`, `super` and `crate`, which gain a trailing underscore. Reserved `Self`
and collisions with generated names such as `Type` are disambiguated with numeric
suffixes. Package-name/version collisions after snake-case conversion are handled
the same way. All natural names are reserved before assigning suffixes, and exact
schema identities determine allocation order. Input order does not affect output.
When names collide, Rust paths can depend on the complete generated package set;
nominal IDs remain fixed. This keeps ordinary names readable without truncating IDs
or treating a Rust spelling as schema identity.

## Values

| Schema type | Rust representation |
|---|---|
| Records/components | Public fields on a named struct |
| Named alias | Tuple newtype, preserving nominal identity |
| Enum/variant | Named enum with unit or single-payload cases |
| Flags | Named struct with one public boolean per flag; `Default` clears all flags |
| Lists | `Vec<T>` |
| Tuples | Native tuples, including `(T,)` and `()` |
| Options/results | Native `Option`/`Result`, with unit for absent result arms |
| Strings and signed integers | `String` and `i8/i16/i32/i64` |
| Other scalars | Corresponding fixed-width Rust primitive |
| Entity/callable references | Generated typed wrappers over host-owned addresses |
| Blobs/streams | Host-defined associated types |

Primitive/container paths are fully qualified, so schema names cannot shadow Rust's
prelude types. Field, parameter and case ordering follows the canonical schema.
Flags have no generated fixed-width bitmask limit and establish no wire layout.

Ordinary scalar/container values derive `Debug`, `Clone` and `PartialEq`; flags also
derive `Copy`, `Default` and `Eq`. Types containing references, blobs or streams,
including indirectly through named values, become generic over `H: Host`. They do
not automatically derive resource traits or require `Host: Clone`. This avoids
inventing cloning/equality semantics for live resources. Their public fields and
newtype payloads remain usable without those traits.

## Host integration and typed references

The generated `__framework::Host` trait supplies entity/behaviour/service address
types, blob and stream types, a framework error type, and behaviour/service invocation
context types. The integration surface is provisional and intentionally does not
choose world IDs, entity IDs, wire handles, executors or cancellation representations.
No implementation objects, world state or execution registrations are generated.

`EntityRef<H>`, `BehaviourRef<H, T>` and `ServiceRef<H, T>` keep addresses opaque.
Callable target parameters remain distinct Rust types even when a host uses the
same underlying representation for several address kinds. Reference cloning and
comparison depend only on the address's traits, not the host or target marker.

`upcast::<InterfaceType>()` requires a generated `Implements` bound. Direct and
transitive interface implementations are supported, including diamonds. Upcasting
changes only the expected contract and preserves the exact backend address; it does
not select an implementation or resolve an abstract provider. Unrelated casts,
downcasts and behaviour/service substitutions fail Rust type checking.

The native SDK supplies world-bound addresses that retain concrete target identity
and validate addresses when resolving them. Constructing a wrapper does not perform
runtime validation or guarantee that its target exists or is available.

## Stateless callable contracts

An interface module exposes `Calls<H, C>` with parent interfaces as supertraits.
Each function is static and takes invocation context first. Its result is a future
whose outer `Result` represents framework failure. A declared domain result remains
inside that outer result:

```rust
fn read(__context: C)
    -> impl Future<Output = Result<Result<Color, SensorError>, H::Error>>;
```

This example abbreviates qualified paths and surrounding generic bounds.
An implementation can use `async fn` to satisfy the generated signature.

Behaviours and services expose `Implementation<H>` with the appropriate inherited
`Calls` bounds. Their context types are `H::BehaviourContext` and `H::ServiceContext`.
Implementations do not receive `self` or a persistent object for each entity. The
future SDK context carries the world/entity/concrete-type/invocation information
described in the handoff; plugins can access transient shared resources through it.

No `Send` requirement or executor policy is imposed by this compiler slice. The
execution and SDK specifications must select their concurrency profile explicitly.
System declarations currently have no IDL functions and produce identity markers;
this does not introduce scheduling hooks or a runtime scheduler.

## Events and conformance

Locally declared application events appear as markers under `declaration::events`.
Each implements `Event<H>` with its owner, payload type and schema member name.
Inherited events keep the original interface's marker/identity; they are not copied
or renamed into child interfaces. Publishing, subscription and delivery are SDK work.

The fixtures under [schema/tests/fixtures/rust](../schema/tests/fixtures/rust) exercise
scalar and resource-dependent values, stateless calls, domain/framework errors,
streams, event payloads, and references retaining their world and concrete identity.
Tests compile generated source with `rustc -D warnings`, run generated-code fixture
tests, and require invalid aliases, reference conversions, upcasts and incomplete
implementations to fail compilation. Cross-package inheritance, name collisions,
Rust keywords and input-order determinism are also covered.
