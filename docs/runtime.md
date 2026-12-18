# Standalone runtime

Core NATS sessions use the runtime's HTTP session endpoint. See
[Core NATS setup and transport contract](nats.md) for deployment and SDK connection
configuration.

The world engine and NATS/HTTP host are internal to the executable-only
`apps/runtime` package. It has no Rust library target or supported embedding API.
SDKs and frontend apps communicate with this separate process through the public
contract. Neither the inspector nor an SDK needs to start a test fixture.

The runtime has no SDK dependencies, including test dependencies. Runtime and SDK
contract tests run independently against fixed wire/value cases. External
[SDK integration tests](sdk-integration.md) launch the executable; inspector browser
tests do the same.

From the repository root:

```sh
cargo run -p framework-runtime -- init
cargo run -p framework-runtime -- nats-config > runtime.nats.conf
nats-server -c runtime.nats.conf
```

Start `cargo run -p framework-runtime -- serve` in another terminal once the broker
is listening. `init` creates `runtime.local.json`, refuses to overwrite an existing
file, and generates two independent random credentials plus NATS service credentials
and an account signing seed. The generated file and default
`framework-data/` directory are ignored by Git. On Unix the configuration is created
with owner-only permissions. Keep configuration files private: they contain bearer
credentials. Credentials are not printed in startup or request logs.

`serve` is the default command. It prints the HTTP session endpoint on stdout after
configuration, recovery and an initial checkpoint succeed. Defaults are
`http://127.0.0.1:7760/v2/sessions` and `http://127.0.0.1:7760/health`. Nothing is started in
the world automatically; clients can inspect/edit it while execution is inactive.

Use a different configuration file with `--config PATH` on either command.
Paths in the file, including `data_dir` and schema paths, are relative to the
configuration file's directory. The listener accepts an IP/port, including a bracketed
IPv6 address. Port zero requests an available port and is reflected in the printed URL.

## Credentials and worlds

The generated `credentials` array contains a `native` and a `browser` entry. Each
has `token`, `kind`, `worlds` and `capabilities`. Supported capabilities are `read`,
`write`, `install-schema`, `execute`, `lifecycle` and `invoke`. Browser grants cannot
include `execute`, even if a client connects without an Origin header. Duplicate
tokens, invalid world slots and unknown fields fail startup without echoing tokens.

Read the browser token for the inspector in PowerShell:

```powershell
$runtimeConfig = Get-Content runtime.local.json -Raw | ConvertFrom-Json
($runtimeConfig.credentials | Where-Object kind -eq 'browser').token
```

Start the inspector with `npm start --prefix apps/inspector`, open
`http://127.0.0.1:8080`, and enter that token and the runtime endpoint. Native Rust,
Python and Node applications use the native token with their normal SDK connect API.

`worlds` is an ordered list of startup world slots. The default configuration has
one empty world, wire handle `1`; credential `worlds: [1]` authorizes that slot.
Additional configured slots receive handles `2`, `3`, etc. These are host slots,
not global or persistent world identifiers. Recovery requires the same world count
and preserves slot order; it fails rather than guessing a new grant mapping.

Each world's `schemas` is a list of local schema package directories and legacy IDL
files. Package directories resolve their manifests and dependency locks automatically.
Legacy IDL files require explicitly supplied exact dependencies. For example, change the first world's entry to:

```json
{ "schemas": ["examples/schemas/sensors"] }
```

The supplied paths are compiled/linked at startup and installed in that world.
Conflicting immutable packages or missing dependencies fail startup. SDKs can also
install schemas later when their credential grants `install-schema`. No application
schemas or example entities are installed intrinsically by the runtime.

## Configuration and limits

The JSON format has `version: 1`. Required fields are `data_dir`, `worlds` and
`credentials`. `listen` defaults to `127.0.0.1:7760`.

`network` accepts the runtime's `ServerConfig` fields with defaults for omissions:
session/call/transfer/stream/subscription admission, queues, payload bounds and
timeouts. `network.allowed_origins` is an exact list of allowed browser origins;
setup includes `http://127.0.0.1:8080`. Change it when serving the inspector elsewhere.
For example, `"max_sessions": 8` limits concurrent sessions. Zero or unsupported
network bounds fail validation before storage is opened.

`snapshots` accepts `SnapshotLimits`: `max_bytes`, `max_worlds`,
`max_entities_per_world`, `max_packages_per_world` and nested `value_encoding` limits.
These bound checkpoint capture/recovery; they are not live entity admission limits.
`blobs` accepts `BlobLimits` for object/grant counts, object/store/chunk bytes and
staging lifetime. Unspecified fields retain the engine defaults. Duration fields
inside these objects use `{ "secs": 5, "nanos": 0 }` JSON objects.

Top-level `checkpoint_interval_ms` and `shutdown_timeout_ms` default to `5000` and
must be between 1 and 3600000 milliseconds. The latter bounds network draining;
final disk capture/sync is awaited and is not a hard real-time deadline.
Configuration input is bounded to 1 MiB and the combined startup schema sources to
16 MiB. These host settings do not change schema identities or wire semantics.

## Persistence, health and shutdown

`data_dir/checkpoints` contains versioned world checkpoints and
`data_dir/blobs` contains durable content. Startup recovers the latest valid
checkpoint, reports any rejected generations, and restores trusted content grants
for references in the recovered worlds. Recovery does not restore registrations,
calls, readiness, subscriptions or active execution. Worlds begin inactive.

Mutation replies acknowledge memory. Periodic checkpoints establish recovery points;
an abrupt stop can lose changes since the last successful checkpoint. The host
emits JSON events on stderr for recovery, readiness, checkpoints, shutdown and errors.

`GET /health` returns JSON with `status`, `checkpoint_generation` and
`checkpoint_failed`. HTTP 200 means ready with no recorded checkpoint failure;
HTTP 503 reports a checkpoint failure or shutdown. It reports process/storage
health, not whether application plugins are ready. A successful later checkpoint
restores healthy status. No credentials or world contents are exposed here.

Ctrl+C stops the process gracefully; Unix also handles SIGTERM, and Windows handles
Ctrl+Break. The host rejects/disconnects sessions, drains network work up to the
configured deadline, writes a final checkpoint and releases its storage lock. A
failed final checkpoint produces a nonzero exit. `--shutdown-stdin` selects line/EOF
shutdown instead of console signals for supervised runs; input is bounded to 1 KiB.

Only one process can own a checkpoint directory. After an abrupt termination a
stale `data_dir/checkpoints/.lock` may remain. Establish that the old owner is gone
before removing that one stale lock file and restarting. The runtime never removes
a potentially live owner's lock automatically. Existing corrupt/unsupported storage
or invalid configuration is reported rather than silently replaced with empty worlds.

The built-in listener serves HTTP bootstrap and bulk/blob access; messaging goes
through the separately managed NATS broker. Remote deployments configure TLS at
both boundaries. SDKs implement the public contract independently of runtime language.
