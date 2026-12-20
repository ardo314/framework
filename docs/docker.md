# Docker applications

With Docker Engine (or Docker Desktop using Linux containers) and Compose v2 or
newer, run from the repository root:

```sh
docker compose up --build -d --wait
```

Open **http://127.0.0.1:8080**. Enter `http://127.0.0.1:7760/v2/sessions` as the
runtime endpoint and obtain the browser credential with:

```sh
docker compose exec runtime jq -r --arg kind browser '.credentials[] | select(.kind == $kind) | .token' /data/runtime.local.json
```

The first runtime start generates fresh native and browser credentials and an
empty, inactive world. Configuration is stored privately in
`/data/runtime.local.json`; checkpoints and blobs are in `/data/framework-data`.
The named `runtime-data` volume preserves both across container recreation and
`docker compose down`. Back up that volume to retain configuration and worlds.
`docker compose down --volumes` deliberately deletes all of this state.

The runtime and inspector images run as unprivileged users; NATS runs as the same
UID as the runtime to read its private generated configuration. A one-shot
`configure` service initializes missing configuration and renders broker configuration
before NATS starts. The runtime starts after broker health, and the inspector starts
after runtime health. Container listeners bind all interfaces,
while Compose publishes only on host loopback. The inspector waits for runtime
health before starting. Its Node server serves assets only; the browser connects
directly to the published runtime endpoint using the public SDK. The Docker
service name `runtime` is not a browser endpoint, and the inspector image contains
no runtime credentials. Use the exact `127.0.0.1` inspector URL above: the generated
configuration permits `http://127.0.0.1:8080` as its browser origin.
Native clients use published NATS port 4222; browsers use its WebSocket listener
on 9222. The runtime bootstraps sessions over HTTP on 7760. All three ports are
published only on host loopback. `nats.client_url` supplies the host-visible native
address while `nats.url` uses the internal Compose service name `nats`.
The separate `broker-config` volume contains only the generated broker configuration;
the broker does not mount world storage or the runtime's signing seed.

```sh
docker compose ps
docker compose logs
docker compose down
```

Stopping sends SIGTERM to the runtime and allows 30 seconds for its final
checkpoint. Abrupt termination can lose changes since the last checkpoint and
leave an ownership lock; see [runtime recovery](runtime.md) before restarting
after a crash. Health checks probe `/health` on the runtime and `/` on the inspector.

## Runtime, inspector and plugins

Start the standard stack together with the camera-free Zivid plugin:

```powershell
docker compose -f compose.yaml -f compose.plugins.yaml up --build -d --wait
```

This overlay adds a Zivid implementation container and a one-shot host world
activation service. At startup the plugin ensures the camera and Zivid schemas,
resolves its persistent key in world 1 and attaches its implementation through
the SDK. It reports healthy when the registration is available. The host issues
a separate world-scoped Read/Write/InstallSchema/Execute credential; activation
uses the host's Lifecycle permission only. An earlier Zivid setup entity can be
adopted from the existing deployment volume.

Open the inspector at `http://127.0.0.1:8080` as usual. Retrieve the browser
credential and inspect the services with the same Compose files:

```powershell
docker compose -f compose.yaml -f compose.plugins.yaml exec runtime jq -r --arg kind browser '.credentials[] | select(.kind == $kind) | .token' /data/runtime.local.json
docker compose -f compose.yaml -f compose.plugins.yaml ps
docker compose -f compose.yaml -f compose.plugins.yaml logs -f zivid-plugin
docker compose -f compose.yaml -f compose.plugins.yaml down
```

The host activation client and plugin share the NATS container's network namespace to use
the advertised loopback broker address. HTTP uses the `runtime` service name;
the host's existing native and browser endpoints are preserved. No Docker Desktop
host-networking setting is required for this stack. The `zivid-config` volume
holds the plugin's restricted credential and any legacy deployment entity ID. Runtime data
remains in `runtime-data`. The default Compose command continues to start the
standard stack. See the [Zivid plugin guide](../examples/zivid_plugin/README.md).

After building the images, run the camera-free Compose acceptance test:

```powershell
python examples/zivid_plugin/tests/compose_acceptance.py
python examples/zivid_plugin/tests/compose_acceptance.py --legacy
```

It uses an isolated Compose project with published ports disabled and verifies
registration, scoped credentials, capture failures and persistence across stack
recreation. Only the test project's resources are removed afterwards.

## Individual images and configuration

Both Dockerfiles use the repository root as their build context:

Runtime image builds use two Rust compiler jobs by default. Override
`CARGO_BUILD_JOBS` with a Docker build argument if needed; `docker compose --parallel 1 build`
also builds the images sequentially.

```sh
docker build -f apps/runtime/Dockerfile -t framework-runtime:local .
docker build -f apps/inspector/Dockerfile -t framework-inspector:local .
docker run --rm -p 127.0.0.1:8080:8080 framework-inspector:local
```

Without arguments the runtime initializes missing configuration in `/data`, then
serves it using the configured external broker. For automatic broker setup use
Compose, which initializes configuration before NATS starts. Existing configuration
is preserved exactly. Explicit arguments use the
ordinary runtime CLI, bypassing automatic initialization. For example, mount a
private configuration directory and use
`framework-runtime:local serve --config /config/runtime.json` after the image
name. Configure `listen` as `0.0.0.0:7760` and `data_dir` as `/data/framework-data`,
mount persistent storage at `/data`, and ensure UID 10001 can read configuration
and write storage. Schema paths must be present in the container. See
[runtime configuration](runtime.md) for all settings. The default health check
expects port 7760; override it if you change the internal listener.

To change the browser origin or published ports, edit the persisted configuration's
`network.allowed_origins` and Compose port mappings together, then restart. The
inspector accepts its existing `--listen`, `--assets` and `--sdk` options as image
arguments; retain `--sdk /app/sdk` when overriding its default command.
Configure the NATS addresses and its browser Origin allowlist consistently as well.
For volumes created by an earlier WebSocket deployment, add the NATS configuration
using [the existing-configuration migration](nats.md#existing-configurations) before
starting Compose. Existing credentials, schemas and persistent world state are kept.

## Acceptance test

After building the images, install the inspector's test dependencies and Playwright
Chromium as described in [inspector validation](inspector.md), then run:

```sh
node apps/inspector/tests/docker.mjs
```

This test requires free host ports 4222, 9222, 7760 and 8080. It uses a unique Compose project
and volumes, opens the packaged inspector in a real browser, creates an entity,
recreates the services and verifies credentials and world state survive. It also
checks the absent legacy endpoint and isolated broker configuration. It removes
only its own containers and volumes on exit.
