# Standard schema packages

Example contracts are ordinary versioned `examples:...@1.0.0` packages under `examples/schemas/`.
Hosts install them explicitly in each world through the normal schema installation
path. Entity identity and runtime fields remain independent of these packages.

## Camera and Zivid

`examples:camera@1.0.0/color2d` defines `get-color2d`, returning a complete PNG file
as `list<u8>`. `examples:zivid@1.0.0/zivid-camera` is a behaviour implementing that
interface and adding `get-zivid-frame`, which returns native `.zdf` file bytes.
Supply both sources when linking or generating bindings. The installable Python
[examples-zivid bindings package](../examples/bindings/py/examples_zivid/README.md) exposes the
root camera contract, including its implementation handlers. The independent Python
[zivid_plugin example](../examples/zivid_plugin/README.md) implements both methods
using the vendor SDK and includes setup, capture and test instructions.

## Spatial transformations

`examples:math@1.0.0` defines `transformation3d`, a component containing
translation in millimetres, a rotation vector in radians and dimensionless scale;
`transform-parent`, a directed relationship from child to parent; and the
`transform3d` behaviour for composed world transformations and point conversion.
The [independent math plugin](../examples/math_plugin/README.md) implements these
methods over persistent world data, using ordinary generated SDK contracts.

## Display names

`examples:names@1.0.0` defines one component:

```text
component name {
    value: string,
}
```

Its exact type ID is `examples:names@1.0.0/name`. A name is optional display text;
entity identity remains the world-scoped entity ID. Labels can repeat, contain
Unicode or be empty. Renaming or removing a name does not replace the entity or
affect another entity's label. The field uses the ordinary string codec and its
configured value/message limits.

Compile the package or generate bindings with the existing compiler:

```sh
cargo run -p framework-schema -- check examples/schemas/names
cargo run -p framework-schema -- generate-rust-sdk examples/schemas/names --output out/standard-names.rs
cargo run -p framework-schema -- generate-python examples/schemas/names --output out/standard_names.py
cargo run -p framework-schema -- generate-typescript examples/schemas/names --output out/standard-names.ts
```

List schema source paths in each configured world's `schemas` array in the
[standalone runtime configuration](runtime.md), or install them through the SDK's
authorized schema operations. The canonical package identity/fingerprint follows the same
exact-version rules as application packages. Future contract changes use a new
package version; no built-in package registry or automatic installation is required.

## Geometry and units

`examples:math@1.0.0` defines nominal `millimetres` and `radians` types,
both represented by `f64`. They remain distinct named types through generated
bindings and the ordinary value codec. A radian value cannot be substituted for
a millimetre field simply because both contain an `f64`.

The same math package provides:

| Record | Fields | Meaning |
| --- | --- | --- |
| `position3` | `x`, `y`, `z`: millimetres | Coordinates in an application-selected right-handed frame |
| `rotation-vector3` | `x`, `y`, `z`: radians | Direction is the rotation axis; Euclidean length is the rotation angle |

The zero rotation vector is identity. Positive rotation follows the right-hand
rule; for example, `(0, 0, pi/2)` takes positive X toward positive Y. No up or
forward axis is selected by these records. The vector is not Euler angles or a
unit axis with a separately stored angle. Stored values use the ordinary `f64`
profile; applications performing geometry calculations check numerical validity
for their operation. There is no implicit unit conversion or angle normalization.

The application example `examples:spatial@2.0.0/sample` stores a frame label, position
and rotation using these linked types. Its frame label is application data. The
standard records introduce no intrinsic world coordinate frame or runtime fields.
Spatial version 2 depends on the consolidated math package; the older version's
unit and geometry identities are distinct. Existing persisted values require an
explicit application migration to adopt the new declarations.

Supply the complete dependency graph explicitly:

```sh
cargo run -p framework-schema -- link examples/schemas/spatial --output out/standard-geometry.json
cargo run -p framework-schema -- generate-rust-sdk examples/schemas/spatial --output sdks/rust/examples/standard/geometry_bindings.rs
cargo run -p framework-schema -- generate-python examples/schemas/spatial --output out/standard_geometry.py
cargo run -p framework-schema -- generate-typescript examples/schemas/spatial --output out/standard-geometry.ts
```

The Rust `standard_geometry` example applies the rotation vector to a position
with Rodrigues' formula, preserving millimetres. It runs locally without a server:

```sh
cargo run -p framework-sdk --example standard_geometry
cargo test -p framework-sdk --test integration standard_geometry
```

The example rotates `(100, 0, 0)` mm by `(0, 0, pi/2)` radians and prints approximately
`(0, 100, 0)` mm. Its computational helper rejects non-finite inputs, angle magnitudes
and results with a typed error. This guard belongs to the example operation; it does
not change the stored-value codec. Tests cover principal/diagonal axes, sign, identity,
nominal-unit rejection, exact dependencies, generated-binding freshness and runtime
roundtrips across independently hosted worlds. It defines no parent/child transform
composition policy.

## Name Rust SDK example

The `standard_names` example connects to a configured runtime, creates an entity and
sets its Name using generated Rust SDK bindings. The selected world must already
have the package installed. Supply a credential granting Read and Write through
the `FRAMEWORK_CREDENTIAL` environment variable, then run:

```sh
cargo run -p framework-sdk --example standard_names -- http://127.0.0.1:7760/v2/sessions 1 "Inspection camera"
```

The URL is illustrative: use the endpoint printed by the standalone runtime. The example
requests Read/Write and prints the created entity ID. It creates the entity and then
attaches the component through the ordinary SDK operations. The checked-in example
bindings are regenerated and compared in the SDK acceptance tests:

```sh
cargo run -p framework-schema -- generate-rust-sdk examples/schemas/names --output sdks/rust/examples/standard/names_bindings.rs
cargo test -p framework-sdk --test integration standard_name
```

The runtime tests also compile this example's helper and exercise explicit package
installation, typed reads/writes, revision-protected rename, duplicate/empty labels,
removal, invalid values and isolation across independently hosted worlds.

Remaining standard contracts and unresolved choices are tracked in
[issue #24](https://github.com/ardo314/framework/issues/24).
