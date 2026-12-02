# Framework

A schema-driven framework for independent plugins and inspectable, portable worlds.

Architectural decisions are in [docs/ARCHITECTURE](docs/ARCHITECTURE). The complete
handoff is tracked in [Milestone 1](https://github.com/ardo314/framework/issues/31).
Each feature issue records its dependencies, acceptance criteria and continuation
state. See [AGENTS.md](AGENTS.md) before resuming development.

## Schema compiler

The first implemented slice is a local-package extended-IDL compiler. It parses and
validates the [sensor example](examples/schemas/sensors.framework) and emits resolved
reflection metadata. Rust 1.85 or newer is required.

```sh
cargo run -p framework-schema -- check examples/schemas/sensors.framework
cargo run -p framework-schema -- compile examples/schemas/sensors.framework
cargo run -p framework-schema -- compile examples/schemas/sensors.framework --output schema.json
```

`check` succeeds silently. `compile` emits JSON to stdout or the selected file.
Failures return a nonzero exit code and `path:line:column: reason` on stderr.
Invalid schemas are rejected before an existing output file is changed.

This source language is provisional Framework IDL, not standard WIT. The JSON
artifact identifies itself as `framework-schema-local-v0.1`; it is not the final
installable artifact, canonical IR, wire encoding or dependency fingerprint format.
The exact implemented syntax and validation rules are documented in
[the compiler reference](docs/schema-compiler.md).

## Development

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The tests cover the handoff example, type resolution, inheritance diamonds and
collisions, persistent-state restrictions, malformed and truncated inputs, ordering,
deep-input bounds and the CLI. No runtime or SDK is included in this compiler slice;
their implementation is tracked in the milestone issues.
