# Local package compiler reference

This describes the compiler implemented under
[issue 1](https://github.com/ardo314/framework/issues/1), extended by
[package linking](schema-packages.md) under issue 2. These provisional rules
do not freeze the unresolved language or schema-identity design in the handoff.

`generate-python <input>... [--output <file>]` links the resolved exact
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

A package contains a [manifest and automatically discovered source files](schema-packages.md). Each UTF-8 source file contains declarations:

```wit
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
letter and then contains lowercase ASCII letters or digits. Manifest versions use exact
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

`T` may name a package-level value declaration or one imported into the source file with
`use package.{type-name as local-name};`. The alias is optional.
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

## Linked packages

The `link` command resolves directory manifests and versionless imports. The
`compile_directory` library API provides the same resolution and lockfile behavior.
Legacy exact source inputs use `compile_packages`.
The [package reference](schema-packages.md) defines canonical bytes and fingerprints.
`generate-rust` and the `generate_rust(&CompiledPackages)` library API emit the
[Rust bindings](rust-bindings.md) implemented under issue 3.

## Language package sources

The SDK generators accept `--package-dir <source-dir>` to emit an independent
source tree, or `--distribution-dir <directory>` to include the native manifest
and generated sources under `src/`. The first schema input selects
the root package. The compiler links its exact transitive dependencies and emits
the root public API. All three generators import independent dependency packages.
Unrelated supplied schemas are excluded.

```powershell
framework-schema generate-packages examples/schemas/zivid --recursive-dir examples/bindings
```

`generate-packages` generates all three native distributions for every package in
the exact resolved dependency closure. Generation visits dependencies first and
deduplicates shared dependencies. The output uses `py/`, `rust/` and `ts/`, each
containing directories such as `examples_camera` and `examples_zivid`. To generate
only one language, use its existing SDK generator with `--recursive-dir`.
When multiple supported versions of one package are in the closure, its directories
include `@<version>`. Scoped npm packages with the same flattened directory name
use `<namespace>@<package>` directories. Remaining directory collisions and
language-specific unsupported graphs are errors. All generated destinations are
checked before any file is written.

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
package](../examples/bindings/py/examples_zivid) contains both its client and implementation
contracts. A consuming Python plugin imports `zivid_camera` from
`examples_zivid`. The package depends on the Python SDK and `examples-camera`,
whose declarations it imports. Both bindings packages can be installed independently
of the camera vendor SDK and plugin implementation.

`--distribution-dir` generates the Python manifest with the target SDK version
and exact direct dependencies from the resolved schema graph, including unused
declared dependencies. Each schema distribution has its own module. Distribution
names join namespace and schema name with hyphens; module names use underscores.
Example distributions live under `examples/bindings/py/<module-name>/`.
Supply the generated dependency distributions to the installer. The SDK composes fingerprints and binding classes from the
imported packages. Conflicting module names, including coexisting versions of the
same schema package, are rejected during Python package generation.

Distribution versions support ordinary numeric SemVer releases and `alpha.N`,
`beta.N`, `rc.N` prereleases mapped to Python `aN`, `bN`, `rcN`. Build labels
are supported when their dot-separated lowercase alphanumeric segments remain
unchanged by Python version normalization. Other valid schema versions produce a
diagnostic in distribution mode. Schema identities and canonical fingerprints
retain the original SemVer in all modes.

Rust distribution generation emits a standalone crate named for its schema
namespace and package, with an exact SDK version and exact direct dependency
requirements in `Cargo.toml`. Rust imports the original value types and interface
traits from the native dependency crates, including transitive namespaces via the
direct dependencies. Each crate exports its own `SCHEMA_ROW` and the linked
`SCHEMA_ROWS` slice; direct dependency fingerprints are verified at compilation,
and the SDK validates the assembled rows when loading metadata. The compiler
rejects flattened crate-name collisions, conflicting versions within a Cargo
compatibility range, and SemVer build labels that Cargo cannot pin. Incompatible
versions of the same crate can use distinct dependency aliases.

The repository workspace includes the generated example crates and resolves their
pinned dependencies through local Cargo patches. Outside the workspace, provide
the corresponding exact packages through a registry or configure local `[patch.crates-io]` entries in
the consuming project's root manifest. Generated distribution manifests contain
portable version requirements.

TypeScript distribution generation emits an ESM npm package scoped by schema
namespace, for example `@examples/zivid`. Its `package.json` lists the target SDK
and exact direct dependencies, and `tsconfig.json` builds JavaScript and declaration
files in `dist/`. Install the corresponding SDK and dependency packages from a
registry or local archives before running `npm run build` in the generated package.
`npm pack` builds and packages its ESM output, which works in Node and in a browser
using a bundler or import map. Native implementation registration still requires
the SDK's Node entry point.

The SDK composes and validates the imported reflection rows and value classes,
deduplicating diamond dependencies. Conflicting fingerprints or duplicate native
class identities for the same nominal type cause an explicit error. npm-scoped
names preserve schema namespaces; coexisting direct versions use npm dependency
aliases. Build metadata and versions outside npm's exact pinning limits are rejected.

Distribution mode updates compiler-owned files and refuses to overwrite a manually
maintained manifest. Use `--package-dir` for owner-managed metadata and `--output`
for linked single-file bindings.

## Plugin handler scaffolds

Generate the bindings for the root schema and its explicit dependencies, then generate
a one-time implementation skeleton. For example, from the repository root:

```powershell
framework-schema generate-python examples/schemas/zivid --recursive-dir examples/bindings
framework-schema scaffold-python examples/schemas/zivid --output main.py
```

The first input to a scaffold command selects the root package. The skeleton includes
each concrete service, behaviour and system in that package, including inherited functions.
Dependencies are linked for types and inherited functions. The skeleton imports the
installed root bindings package and leaves handler bodies for the developer. Its
imperative startup ensures the generated schema closure, resolves behavior entities
using editable stable keys, attaches implementation objects and runs the SDK lifecycle.
Install the generated root package, its resolved dependencies and the target SDK before
building or running the plugin. Rust skeletons also require Tokio with the `macros`
and `rt-multi-thread` features.

| Language | Bindings command | Scaffold command | Example package import |
| --- | --- | --- | --- |
| Python | `generate-python` | `scaffold-python` | `examples_zivid` |
| Node TypeScript | `generate-typescript` | `scaffold-typescript` | `@examples/zivid` |
| Rust | `generate-rust-sdk` | `scaffold-rust` | `examples_zivid` |

For linked single-file bindings, generate the bindings with `--output` and pass
`--linked` before the scaffold's output option. The skeleton then imports the local
`bindings.py`, `bindings.ts` or `bindings.rs` file.

Scaffold commands refuse to overwrite existing files. Regenerate bindings when the
schema evolves and update the implementation to satisfy the new typed contract.
