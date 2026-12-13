# Standard schema packages

Standard contracts are ordinary versioned packages under `schemas/standard/`.
Hosts install them explicitly in each world through the normal schema installation
path. Entity identity and runtime fields remain independent of these packages.

## Display names

`framework:names@1.0.0` defines one component:

```text
component name {
    value: string,
}
```

Its exact type ID is `framework:names@1.0.0/name`. A name is optional display text;
entity identity remains the world-scoped entity ID. Labels can repeat, contain
Unicode or be empty. Renaming or removing a name does not replace the entity or
affect another entity's label. The field uses the ordinary string codec and its
configured value/message limits.

Compile the package or generate bindings with the existing compiler:

```sh
cargo run -p framework-schema -- check schemas/standard/names.framework
cargo run -p framework-schema -- generate-rust-sdk schemas/standard/names.framework --output out/standard-names.rs
cargo run -p framework-schema -- generate-python schemas/standard/names.framework --output out/standard_names.py
cargo run -p framework-schema -- generate-typescript schemas/standard/names.framework --output out/standard-names.ts
```

An embedding Rust host compiles the source with `framework_schema::compile_packages`
and calls `WorldStore::world_mut(world_id)?.install_packages(&packages)?` for each
world that needs it. The canonical package identity/fingerprint follows the same
exact-version rules as application packages. Future contract changes use a new
package version; no built-in package registry or automatic installation is required.

## Rust SDK example

The `standard_names` example connects to a configured runtime, creates an entity and
sets its Name using generated Rust SDK bindings. The selected world must already
have the package installed. Supply a credential granting Read and Write through
the `FRAMEWORK_CREDENTIAL` environment variable, then run:

```sh
cargo run -p framework-sdk --example standard_names -- ws://127.0.0.1:8081/v1/ws 1 "Inspection camera"
```

The URL is illustrative: use the endpoint printed by your embedding host. The example
requests Read/Write and prints the created entity ID. It creates the entity and then
attaches the component through the ordinary SDK operations. The checked-in example
bindings are regenerated and compared in the SDK acceptance tests:

```sh
cargo run -p framework-schema -- generate-rust-sdk schemas/standard/names.framework --output crates/sdk/examples/standard/names_bindings.rs
cargo test -p framework-sdk --test integration standard_name
```

The runtime tests also compile this example's helper and exercise explicit package
installation, typed reads/writes, revision-protected rename, duplicate/empty labels,
removal, invalid values and isolation across independently hosted worlds.

Remaining standard contracts and unresolved choices are tracked in
[issue #24](https://github.com/ardo314/framework/issues/24).
