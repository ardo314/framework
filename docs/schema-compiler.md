# Local package compiler reference

This describes the compiler implemented under
[issue 1](https://github.com/ardo314/framework/issues/1), extended by
[package linking](schema-packages.md) under issue 2. These provisional rules
do not freeze the unresolved language or schema-identity design in the handoff.

`generate-python <input>... [--output <file>]` links the explicitly supplied exact
dependency set and emits a Python 3.11+ module of typed values, component adapters
and concrete inline callable/registration adapters
for `framework-world-sdk`. See [the Python SDK guide](python-sdk.md) for generated
names, local contracts, validation and current limits. This command uses the same
compiler and canonical fingerprints as the Rust generators.

`generate-typescript <input>... [--output <file>]` emits an ES2022 TypeScript module
of typed nominal values, component value classes and exact local contracts for
`@framework/world-sdk`. See [the TypeScript SDK guide](typescript-sdk.md) for naming,
bigint mappings, top-level await, validation and current limits. This command uses
the same linked canonical packages and generated SDK adapters.

## Source structure

One UTF-8 input contains one exact-version package, followed by declarations:

```wit
package example:sensors@1.0.0;

record reading { value: f64, }
enum failure { unavailable, read-failed }
interface sensor {
    read: func() -> result<reading, failure>;
    samples: func() -> stream<reading>;
    changed: event<reading>;
}
component last-reading {
    reading: reading,
}
behaviour simulated-sensor implements sensor;
service sensor-service implements sensor;
system processing;
relationship parent;
```

Identifiers are lowercase kebab-case: each hyphen-separated segment starts with a
letter and then contains lowercase ASCII letters or digits. Versions use exact
SemVer, including optional prerelease and build metadata. Whitespace, line comments
and nested block comments are accepted. Declarations may refer forward to types.

Records, enums, flags, variants and type aliases are package-level declarations.
Interfaces contain functions and events. Behaviours and services contain functions
and events and can implement multiple interfaces. Interfaces can also implement
multiple interfaces. Components contain fields. Systems and relationships are
empty declarations in this slice. Empty declaration bodies or `;` are accepted.

Records, components, function parameters, enum/flags cases and variant cases use
commas; trailing commas are accepted. Functions, events, aliases and imports end in
semicolons. Record/enum/flags/variant definitions end with their closing brace.

## Value syntax

| Kind | Syntax |
|---|---|
| Scalars | `bool`, `u8/u16/u32/u64`, `s8/s16/s32/s64`, `f32/f64`, `char`, `string` |
| Sequence | `list<T>` |
| Product | `tuple<A, B>`; empty tuples are accepted |
| Optional | `option<T>` |
| Result | `result`, `result<T>`, `result<T, E>`, `result<_, E>`, `result<T, _>` |
| Tagged union | `variant name { empty, value(T), }` |
| Flags | `flags name { read, write }` |
| Alias | `type name = T;` |
| Entity reference | `entity-ref` |
| Callable references | `behaviour-ref<contract>`, `service-ref<contract>` |
| Binary content | `blob` |
| Ongoing sequence | `stream<T>` in function signatures |

`T` may name a package-level value declaration or one imported at package scope with
`use namespace:package@version{type-name as local-name};`. The alias is optional.
The same import syntax works for interfaces and other declarations. Import aliases
are lexical and cannot be re-exported. Component field names are independent of
package declaration names. Callable reference targets must be the appropriate
concrete executable kind or an interface.

## Validation and reflection

The compiler rejects duplicate symbols, fields, parameters and cases; unknown names;
invalid reference target kinds; inheritance cycles; duplicate interface declarations
in an `implements` clause; and recursive value types, including recursion through
lists or aliases. Enums and variants need at least one case; flags may be empty.
Type constructors and primitive names cannot be shadowed in the value-type namespace.

Diamond inheritance of the same original callable is accepted. Unrelated inherited
callables with the same name, and local redeclarations of inherited callables, are
rejected conservatively until the language collision rules are settled. This does
not establish automatic compatibility based on equal method signatures.

Streams are rejected in component fields and event payloads, including through
records, aliases, lists, options, tuples and results. Event payload size is not
enforced by this compiler; delivery bounds belong to communication implementation.

Named value types and implemented interfaces resolve to nominal IDs:
`namespace:package@version/type` and
`namespace:package@version/interface`, respectively. The reflection artifact records
direct interface contracts; consumers can compute transitive closure. Declarations,
interface members and direct contracts are sorted deterministically.
Component/record field order and enum/flags/variant case order are preserved.
Source positions are available in diagnostics and the in-memory model, but excluded
from artifact JSON.

Type syntax nesting is bounded at 64 to reject adversarial recursive input safely.
Alias and inheritance graph traversal is iterative, so long dependency chains do not
consume the native call stack.

## Linked packages and next compiler slice

The `link` command and `compile_packages` library API resolve explicitly supplied
exact-version external imports, implemented interfaces and callable reference targets.
The [package reference](schema-packages.md) defines canonical bytes and fingerprints.
`generate-rust` and the `generate_rust(&CompiledPackages)` library API emit the
[Rust bindings](rust-bindings.md) implemented under issue 3. Runtime artifact loading
and transport SDKs remain subsequent work.

## Language package sources

The SDK generators accept `--package-dir <source-dir>`. The first schema input
selects the root package. The compiler links its exact transitive dependencies
and emits the root public API together with the linked contracts; unrelated
supplied schemas are excluded from the generated source tree.

```powershell
framework-schema generate-python examples/schemas/zivid.framework examples/schemas/camera.framework --package-dir examples/zivid_bindings/src/examples_zivid
framework-schema generate-typescript examples/schemas/zivid.framework examples/schemas/camera.framework --package-dir src
framework-schema generate-rust-sdk examples/schemas/zivid.framework examples/schemas/camera.framework --package-dir src
```

| Language | Package entry point | Linked source |
| --- | --- | --- |
| Python | `__init__.py` and `py.typed` | `_bindings.py` |
| TypeScript | `index.ts` | `bindings.ts` |
| Rust | `lib.rs` | `bindings.rs` |

The entry point directly exports root declarations, including typed clients,
implementation contracts, registration adapters and event bindings. The
`linked` module exposes the exact dependency namespaces using the existing
versioned names. Package metadata and the canonical schema graph are also
exported. Regeneration can update compiler-owned source files and refuses to
overwrite developer-owned files.

For example, the independently installable [Zivid bindings
package](../examples/zivid_bindings) contains both its client and implementation
contracts. A consuming Python plugin imports `zivid_camera` from
`examples_zivid`. The package depends on the Python SDK and can be installed
without the camera vendor SDK or the plugin.

The generator produces language source trees. Distribution metadata such as
`pyproject.toml`, `package.json` and `Cargo.toml` is maintained by the package
owner. Currently the exact dependency closure is bundled inside the generated
source. Resolving separately published generated dependency packages is future
work. The existing `--output` mode still supports linked single-file bindings.

## Plugin handler scaffolds

Generate the bindings for the root schema and its explicit dependencies, then generate
a one-time implementation skeleton. For example, from the repository root:

```powershell
framework-schema generate-python examples/schemas/zivid.framework examples/schemas/camera.framework --output bindings.py
framework-schema scaffold-python examples/schemas/zivid.framework examples/schemas/camera.framework --output main.py
```

The first input to a scaffold command selects the root package. The skeleton includes
each concrete service and behaviour in that package, including inherited functions.
Dependencies are linked for types and inherited functions. The skeleton references the
generated bindings file and leaves handler bodies for the developer.

| Language | Bindings command | Scaffold command | Bindings filename |
| --- | --- | --- | --- |
| Python | `generate-python` | `scaffold-python` | `bindings.py` |
| Node TypeScript | `generate-typescript` | `scaffold-typescript` | `bindings.ts` |
| Rust | `generate-rust-sdk` | `scaffold-rust` | `bindings.rs` |

Scaffold commands refuse to overwrite existing files. Regenerate bindings when the
schema evolves and update the implementation to satisfy the new typed contract.
