# Package linking and fingerprints

This describes the versioned implementation rules delivered for
[issue 2](https://github.com/ardo314/framework/issues/2). They are reviewable v0.1
choices, rather than a claim that the handoff had already finalized package
compatibility, canonicalization or dependency hashing. No compatibility or migration
between nominal versions is inferred.

## Source packages

A schema package is a directory containing `schema.toml` and a `src/` directory.
The compiler discovers UTF-8 `.framework` files recursively below `src/`.

```text
camera/
  schema.toml
  schema.lock
  src/
    types.framework
    interfaces.framework
```

```toml
[package]
name = "examples:camera"
version = "1.2.0"

[dependencies]
"examples:geometry" = "^2.0.0"
```

Names and versions are declared in the manifest. A simple name such as `camera`
uses the `schema:camera` nominal namespace. A qualified name preserves its explicit
namespace, as in the migrated examples. A dependency key can be qualified to select
that namespace. Unqualified dependency keys select a unique matching package name
among available packages. Source imports use the short name in either case.

```wit
use geometry.{position3, rotation-vector3 as rotation};

record camera-pose {
    position: position3,
    orientation: rotation,
}
```

All declarations share the package namespace and can reference declarations from
any other source file in the same package directly. Import aliases belong to the
file containing the import. Each import must select a declaration defined directly
by a manifest dependency. Duplicate declarations are rejected across files and
aliases cannot collide with package declarations or reserved type names.

### Local dependency resolution

Sibling package directories are discovered automatically. Additional package
paths can be passed after the root directory to the compiler commands. They supply additional dependency candidates. Versions are
selected independently for each dependency edge, highest matching version first.
Exact versions may coexist if different consumers require them. Multiple directories
claiming the same exact package identity, ambiguous package names, missing versions,
and package cycles cause errors. All declared dependencies participate in the
fingerprint, including unused dependencies.

Supported range forms include exact `1.2.3`, caret `^1.2.3`, tilde `~1.2.3`,
comparators `>=1.0.0 <2.0.0`, wildcards `1.*` and `*`, partial versions such as
`1.2`, hyphen ranges such as `1.2.3 - 2.0.0`, and alternatives separated by `||`. Exact versions may include prerelease
and build metadata. Range matching uses SemVer prerelease rules.

A successful first compilation writes `schema.lock` with the exact dependency
edges and dependency fingerprints. Keep this file with the source package.
Subsequent builds use its graph and reject changed dependency content. Dependency
packages with their own lockfiles also pin their resolved dependency graphs.
Conflicting lockfiles cause an error. Source edits
to the root package remain possible. `update` explicitly resolves the graph again
and replaces the lock upon successful compilation. Runtime configuration can load
package directories, using their locks when present and performing no lock writes.

```sh
cargo run -p framework-schema -- check examples/schemas/zivid
cargo run -p framework-schema -- resolve examples/schemas/zivid
cargo run -p framework-schema -- update examples/schemas/zivid
cargo run -p framework-schema -- compile examples/schemas/zivid --output bundle.json
cargo run -p framework-schema -- generate-python examples/schemas/camera --package-dir examples/bindings/py/examples_camera/src/examples_camera
cargo run -p framework-schema -- generate-python examples/schemas/zivid --package-dir examples/bindings/py/examples_zivid/src/examples_zivid
```

`compile` on a directory emits the linked canonical bundle, as does `link`.
The exact reconstruction source carried by compiled packages retains file scopes
and resolved dependencies. Package manifests and source paths are excluded from
canonical bytes. Moving a declaration between files preserves its identity and
fingerprint when its resolved definition and dependency set stay the same.

## Exact source inputs and compatibility

Each legacy standalone source defines one complete package with an exact SemVer identity, including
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

## Exact source imports

One package-scoped `use` imports any explicitly named declaration from an exact
package version. Types and interfaces use the same syntax:

```wit
package demo:device@1.0.0;

use demo:types@1.0.0{reading as sample};
use demo:api@1.0.0{sensor};

record observation { value: sample, }
behaviour simulated-sensor implements sensor;
component wiring {
    target: behaviour-ref<sensor>,
}
```

Import names are visible throughout the package. `as` is optional, and duplicate
aliases, collisions with package declarations and reserved type names are rejected.
Imports resolve only declarations directly defined by the exact target package.
The imported declaration must have the kind required at its use site. All nominal
IDs use `namespace:package@version/declaration`, including named values. The
existing explicit `namespace:package/interface@version` spelling also resolves
callable references and implemented interfaces. Import aliases remain lexical.

## Dependency graph and validation

A package directly depends on its manifest dependencies and every other package named by an explicit import,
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

Declarations omit lexical `use` aliases. Package-level value declarations have kind
`type` and exactly one same-named member describing the record, enum, flags, variant
or alias. Named value references, interface contracts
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
not establish trust or authorize execution. The package-level type declaration kind
extends the provisional v0.1 format. Migrated value declarations have new nominal
IDs and fingerprints. The linked golden vectors cover the new representation.
Previously installed schemas with interface-owned values require migration before
using the new compiler.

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
