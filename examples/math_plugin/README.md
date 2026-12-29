# Math plugin

An independent Rust implementation of `examples:math@1.0.0/transform3d`.
The world owns the transformation component and parent relationship. One native
registration handles calls to any entity to which the concrete behaviour is attached,
including entities created while the plugin runs.

## Install and run

From the repository root, build the math plugin against the public Rust SDK and
the exact generated math bindings:

```powershell
cargo build -p math-plugin --locked
```

Include `examples/schemas/math` in the selected world's `schemas` array in
the [runtime configuration](../../docs/runtime.md) before starting the runtime
and NATS. The package contains units, geometry and transformation declarations.
Set `FRAMEWORK_CREDENTIAL` (or `FRAMEWORK_CREDENTIAL_FILE`) to a native credential
with Read and Execute for the world. The plugin uses the host-installed schema.

```powershell
$env:FRAMEWORK_URL = 'http://127.0.0.1:7760/v2/sessions'
$env:FRAMEWORK_WORLD = '1'
cargo run -p math-plugin --locked
```

The host activates the world. The plugin renews readiness on lifecycle changes
and unregisters on exit. Existing transform data and attachments remain persistent.

## Create a hierarchy in the inspector

Connect with Read and Write. Create two entities and add a `transformation3d`
component to each. For the parent use, for example:

```json
{
  "translation": { "x": 100, "y": 0, "z": 0 },
  "rotation": { "x": 0, "y": 0, "z": 1.5707963267948966 },
  "scale": { "x": 1, "y": 1, "z": 1 }
}
```

For the child use a translation of 10 mm on X, zero rotation and unit scale.
In Relationships choose `transform-parent`, anchor the child, select outgoing
direction and add the parent entity as its neighbour. Attach `transform3d` to
the child through the entity inspector. When the world is running and the plugin
is ready, invoke its methods with Read and Invoke. The child's local origin maps
to `(100, 10, 0)` mm in world coordinates.

## Contract

`Transformation3D` stores translation in millimetres, a right-handed rotation
vector in radians, and dimensionless scale along the three local axes. It maps
a local column vector into its parent frame by scale, then rotation, then
translation. An entity with no outgoing `TransformParent` edge is relative to the
world frame. Every ancestor must have a transformation component. The relationship
is directed from child to parent; the plugin checks zero or one parent and cycles
when calculating results. Framework's generic relationship rules still apply.

| Method | Result |
| --- | --- |
| `get-world-transformation` | Composed row-major 4×4 affine matrix; translation column in mm |
| `to-world(point)` | Local point expressed in world coordinates |
| `to-local(point)` | World point expressed in local coordinates |

The matrix preserves shear introduced by combining nonuniform scale and rotation.
Negative scale is supported. Zero scale is permitted for forward mapping and
returns `singular` for inverse mapping. Typed error results also cover missing
transformation data, multiple parents, cycles, and non-finite numeric inputs or
results. No hierarchy state is cached. Each call reads component values and queries
for parents along the selected path; edits during a call can appear in different
reads. The example uses the existing finite structural query operation and inherits
its runtime response bounds.

## Regenerate and validate

```powershell
cargo run -p framework-schema -- generate-rust-sdk examples/schemas/math --distribution-dir examples/bindings/rust/examples_math
cargo build -p framework-runtime -p math-plugin --locked
cargo test -p math-plugin --test acceptance --locked
```

The Rust acceptance test launches independent runtime and math plugin processes
and a real NATS broker. It creates a hierarchy through the public SDK and checks
parent composition, scale, shear, inverse mapping, edits and errors. The pinned
`nats-server` must be on PATH (or set `NATS_SERVER_BIN`).

To additionally exercise browser creation and editing using the actual inspector,
build the inspector and run the browser acceptance test separately:

```powershell
npm run build --prefix sdks/typescript
npm run build --prefix apps/inspector
cargo test -p math-plugin --test acceptance --locked -- --ignored
```

The browser variant requires the inspector's installed Playwright Chromium
browser. Rust owns process supervision and invokes the plugin through its SDK;
the browser script performs the inspector interactions.
