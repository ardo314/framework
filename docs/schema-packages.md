# Package linking and fingerprints

This describes the versioned implementation rules delivered for
[issue 2](https://github.com/ardo314/framework/issues/2). They are reviewable v0.1
choices, rather than a claim that the handoff had already finalized package
compatibility, canonicalization or dependency hashing. No compatibility or migration
between nominal versions is inferred.

## Explicit inputs and exact identities

Each source defines one complete package with an exact SemVer identity, including
any prerelease or build metadata. Supply every dependency explicitly:

```sh
cargo run -p framework-schema -- link schema/tests/fixtures/linked/types.framework schema/tests/fixtures/linked/api.framework schema/tests/fixtures/linked/device.framework --output bundle.json
```

Input order is irrelevant. The compiler does not fetch packages or select a nearby
version. Different exact versions coexist; a request for `1.0.0` is not satisfied by
`1.0.1` or `2.0.0`. Multiple inputs claiming the same identity must have equal
canonical definitions and dependency fingerprints. Equivalent inputs are deduplicated;
conflicting definitions are rejected with both source names. Files are complete
definitions, not additive fragments of one package.

The original `check` and `compile` commands and `compile(source)` API retain their
single-package behavior and local reflection format. Use `link` or
`compile_packages(&[SchemaSource { name, text }, ...])` for package sets. Multi-source
errors include the originating source name, line and column. Source names only aid
diagnostics and never affect canonical bytes.

## External paths

The external path shape follows the
[WIT use-path convention](https://github.com/WebAssembly/component-model/blob/main/design/mvp/WIT.md#item-toplevel-use),
with an exact version required by this implementation:

```wit
package demo:device@1.0.0;

interface types {
    use demo:types/values@1.0.0.{reading as sample};
    record observation { value: sample, }
}
behaviour simulated-sensor implements demo:api/sensor@1.0.0;
component wiring {
    target: behaviour-ref<demo:api/sensor@1.0.0>,
}
```

The same qualified path is accepted in `use`, `implements`, `behaviour-ref` and
`service-ref`. Bare names continue to refer to the current package. Internal nominal
IDs retain the existing `namespace:package@version/declaration` shape; a value type
adds `/type-name`. External path spelling therefore differs from the internal ID.

Only directly declared value types can be imported. Import aliases remain lexical
and are not re-exported in this slice. Ordinary type aliases (`type name = T`) are
distinct named declarations and are retained. The source remains extended Framework
IDL, including its non-WIT behaviours, components, services, systems and relationships.

## Dependency graph and validation

A package directly depends on every other package named by an explicit import,
implemented interface or callable reference, including unused imports. An explicitly
qualified reference to its own package does not create a dependency edge. Package
dependency cycles are rejected, even when individual value types would be acyclic.
This permits bottom-up fingerprint computation with a small deterministic contract.

Name resolution, reference-kind checks, inheritance collision detection, recursive
value-type rejection and transient stream restrictions operate across package
boundaries. Diamond inheritance of the same original callable is allowed; unrelated
callable collisions remain conservatively rejected. Package dependency ordering and
type/inheritance traversal are iterative.

## Canonical representation

Each linked package has a `framework-schema-ir-v0.1` schema containing:

- Its exact nominal package identity.
- Direct dependencies, sorted by exact package identity, each with a fingerprint.
- Declarations sorted by local name, with nominal IDs, kinds, direct interface
  contracts and resolved members.

Declarations omit lexical `use` aliases. Named value references, interface contracts
and callable reference targets use fully resolved nominal IDs. Source positions,
file names, comments and whitespace are excluded. Interface members and direct
contracts are sorted; component/record field order, function parameter order, tuple
order and enum/flags/variant case order are preserved. Empty arrays and absent
optional payloads remain represented as `[]` and `null` according to the schema.

Canonical bytes are compact UTF-8 JSON with every object key sorted lexicographically,
no insignificant whitespace and no trailing newline. Arrays retain the order above.
This schema metadata contains no numeric application values, so it does not define
floating-point or application-value canonicalization. Existing local reflection JSON
is not used as fingerprint input.

## Fingerprint calculation

For each package, after computing its direct dependencies:

```text
canonical = canonical JSON bytes of its framework-schema-ir-v0.1 schema
digest = SHA-256(UTF-8("framework-schema-sha256-v0.1") || 0x00 || canonical)
fingerprint = "sha256:" || lowercase hexadecimal(digest)
```

The fingerprint is separate from nominal identity. Equal-looking layouts with
different names or exact versions remain distinct types. Changing a dependency's
definition changes its fingerprint, then each dependent fingerprint transitively.
An unrelated supplied package does not affect an existing package's fingerprint.
Import renaming and input ordering do not affect fingerprints.

This is deliberately package-granular: changing an unused declaration or dependency
still changes the package fingerprint. It avoids per-type dependency slicing and
partial compatibility rules. A fingerprint detects differing definitions; it does
not establish trust or authorize execution. Representation changes require an
explicit format/hash version change and review of the golden vectors.

## Bundle and conformance fixtures

`framework-schema-bundle-v0.1` contains all supplied packages sorted by exact identity.
Each entry contains `schema` and its separate `fingerprint`. It is schema metadata,
not an encoded world, runtime state snapshot or network value envelope.

The [linked fixtures](../schema/tests/fixtures/linked) contain three source packages,
their exact canonical byte files and pinned SHA-256 results. Their hashes were also
verified using Python's independent JSON encoder and `hashlib.sha256` with the formula
above. Rust tests compare compiler results to those pinned vectors; tests do not
regenerate expected results. Golden changes must be reviewed as format changes, not
silently refreshed to make a test pass.

The [Rust generator](rust-bindings.md) consumes these linked package objects.
Validated compiler objects can be installed into the [local world store](world-store.md).
Loading external serialized artifacts remains subsequent implementation work. Package linking
does not add a package registry, automatic version compatibility,
source-package merging, imported-type re-exports or a runtime.
