# zivid_plugin

Independent native Python implementation of `examples:zivid@1.0.0/zivid-camera`.
It inherits `examples:camera@1.0.0/color2d`: `get-color2d` returns a complete sRGB
PNG file as bytes. `get-zivid-frame` captures a fresh 2D+3D frame and returns the
native `.zdf` file bytes. Calls capture independently; they do not share a frame.
Both returns are ordinary `list<u8>` values, using negotiated HTTP bulk transfer
when needed. There are no durable blob references or vendor Python objects on the wire.

Install Zivid Software and its supported Python SDK (2.18 or newer, before 3.0).
The implementation follows the [Zivid capture tutorial](https://support.zivid.com/en/latest/camera/academy/camera/capture-tutorial.html).
From the repository root, install the SDK, generated bindings and plugin in a virtual environment:

```powershell
python -m pip install ./sdks/python ./examples/bindings/py/examples_camera ./examples/bindings/py/examples_zivid "./examples/zivid_plugin[camera]"
```

Start NATS and the runtime as described in [the runtime guide](../../docs/runtime.md).
Set `FRAMEWORK_CREDENTIAL` (or `FRAMEWORK_CREDENTIAL_FILE`) to a native credential
for the selected world with Read, Write, InstallSchema and Execute. The plugin
ensures its exact generated schemas and resolves a persistent entity by key at
each startup, then attaches its implementation through the SDK. The host can
activate the world using its Lifecycle credential in the inspector. Callers need
Read/Invoke.

Supply YAML settings exported for your camera from Zivid Studio:

```powershell
python -m zivid_plugin --world 1 --settings2d C:/captures/2d.yml --settings3d C:/captures/3d.yml --serial-number YOUR_SERIAL
```

For a vendor file camera, replace `--serial-number` with `--file-camera C:/captures/camera.zfc`.
Omitting both selects the SDK's default connected camera. `--entity-key` overrides
the default key derived from the serial number (or the default-camera key). Use
`--entity` to adopt an existing entity explicitly. One process owns one camera
entity; it rejects calls for other entities attached to this behaviour. Only one
implementation of this concrete behaviour can register in a world at a time.
The host controls start/pause/stop. The process renews readiness on lifecycle changes,
unregisters on exit, and leaves persistent entities intact.

## Camera-free Docker image

To start the runtime, broker, inspector and camera-free Zivid plugin together,
run from the repository root:

```powershell
docker compose -f compose.yaml -f compose.plugins.yaml up --build -d --wait
```

The plugin installs the schemas and creates or reuses its keyed entity in world 1
as part of its normal startup. The host activation service starts the world.
Open `http://127.0.0.1:8080` to inspect the entity.
See [Docker applications](../../docs/docker.md#runtime-inspector-and-plugins)
for the browser credential and shutdown command.

### Standalone container

Build the image from the repository root:

```powershell
docker build -f examples/zivid_plugin/Dockerfile -t framework-zivid-plugin:local .
```

The image registers the Zivid behavior with `--no-camera`. It requires only the
Framework SDK and generated bindings. Both capture methods report an implementation
error because no device is configured. The same mode is available in a native
installation with `python -m zivid_plugin --no-camera`.

Start the runtime and NATS, and set `FRAMEWORK_CREDENTIAL` to the native
Read/Write/InstallSchema/Execute credential in the launching shell. With a local runtime and broker:

```powershell
$runtimeConfig = Get-Content runtime.local.json -Raw | ConvertFrom-Json
$env:FRAMEWORK_CREDENTIAL = ($runtimeConfig.credentials | Where-Object kind -eq 'native').token
docker run --rm --name zivid-plugin --network host --env FRAMEWORK_CREDENTIAL framework-zivid-plugin:local --world 1
```

Host networking connects to the default local HTTP
and NATS endpoints. On Docker Desktop, enable [host networking](https://docs.docker.com/engine/network/drivers/host/)
in Settings > Resources > Network before running this command with Linux containers.
For a remote runtime, pass `--url` and ensure its advertised native NATS address is
reachable from the container; the usual bridge network can then be used.

The container registers transient execution against the existing entity. Stop any
previous Zivid implementation in that world before running the container. Stop it
with Ctrl+C or `docker stop zivid-plugin` to unregister. Native camera capture requires the
`camera` extra, compatible Zivid Software and appropriate device/GPU access.

## Capture results

Use the generated client from another Python process to save the results:

```python
from pathlib import Path
from examples_zivid import zivid_camera

# world is an SDK world handle with Read/Invoke permissions.
camera = zivid_camera.Client(world, world.entity(1))
Path("color.png").write_bytes(await camera.get_color2d())
Path("frame.zdf").write_bytes(await camera.get_zivid_frame())
```

Device operations run sequentially on a dedicated thread. Cancellation ends the
caller wait cooperatively; a vendor capture already in progress finishes before
the next device operation. Device failures become SDK implementation errors and
are never retried. Temporary files are removed after encoding. `--max-bytes`
limits each encoded result before loading it into memory (default 256 MiB).
Configure the runtime and caller's bulk/value limits for your expected frame sizes;
the SDK caller's default bulk limit is 64 MiB. Captures and encoding can still use
substantial vendor/GPU memory. Physical device behavior requires hardware validation.

Regenerate bindings and run the hardware-free tests from the repository root:

```powershell
cargo run -p framework-schema -- generate-python examples/schemas/camera --distribution-dir examples/bindings/py/examples_camera
cargo run -p framework-schema -- generate-python examples/schemas/zivid --distribution-dir examples/bindings/py/examples_zivid
python -m pip install ./sdks/python ./examples/bindings/py/examples_camera ./examples/bindings/py/examples_zivid
$env:PYTHONPATH = "examples/zivid_plugin/src"
python -m unittest discover -s examples/zivid_plugin/tests -v
python sdks/python/tests/run_conformance.py
```

The SDK conformance suite tests the generated inherited/custom calls, registration
and entity rejection over a real runtime/NATS connection using a test device.
It does not claim that test payloads validate vendor PNG/ZDF encoding or hardware.

## Implementation

`CameraImplementation` implements the generated `zivid_camera.Implementation`
class with two typed asynchronous capture handlers. The generated `bind` adapter
and SDK `serve_plugin` runner handle registration and lifecycle. The device-specific
code manages the vendor capture thread and the selected camera entity.

The generated bindings are distributed separately as `examples-zivid`. The plugin
imports the root schema's `zivid_camera` contract directly from `examples_zivid`.
