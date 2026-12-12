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
the same linked canonical packages; online SDK adapters remain separate work.

## Source structure

One UTF-8 input contains one exact-version package, followed by declarations:

```wit
package example:sensors@1.0.0;

interface types {
    record reading { value: f64, }
    enum failure { unavailable, read-failed }
}
interface sensor {
    use types.{reading, failure};
    read: func() -> result<reading, failure>;
    samples: func() -> stream<reading>;
    changed: event<reading>;
}
component last-reading {
    use types.{reading};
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

Interfaces contain records, enums, flags, variants, aliases, functions, events and
local imports. Components contain fields and local imports. Behaviours and services
contain functions, events and local imports, and may implement multiple interfaces.
Interfaces may also implement multiple interfaces. Systems and relationships are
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

`T` may name a locally declared value type or one imported with
`use interface-name.{type-name as local-name};`. The alias is optional. Only named
value types declared directly in the source interface can be imported; this slice
does not re-export imported names. Component field names are independent of imported
type names. Top-level component types are not currently usable as ordinary value
types. Callable reference targets must be the appropriate concrete executable kind
or an interface; names resolve within this package.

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
`namespace:package@version/declaration/type` and
`namespace:package@version/interface`, respectively. The reflection artifact records
direct interface contracts; consumers can compute transitive closure. Declarations,
interface members, imports and direct contracts are sorted deterministically.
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
