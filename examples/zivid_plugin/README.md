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
python -m pip install ./sdks/python ./examples/bindings/py/examples_camera ./examples/bindings/py/examples_zivid ./examples/zivid_plugin
```

Configure the runtime world's `schemas` array with `examples/schemas/zivid` (path relative to the runtime configuration). The camera package is resolved automatically.
The runtime needs a native credential with Read/Execute; setup additionally needs
Write/Lifecycle and the caller needs Invoke. Start NATS and the runtime as described
in [the runtime guide](../../docs/runtime.md).

Create the persistent entity and attach its behaviour once through an authorized
setup client. Schema installation, entity lifetime and transient registration are
separate. For example, with `FRAMEWORK_CREDENTIAL` set to the setup credential:

```python
import asyncio
import os
from framework_sdk import Capability, Client, LifecycleAction
from examples_zivid import zivid_camera

async def setup():
    async with await Client.connect("http://127.0.0.1:7760/v2/sessions",
            os.environ["FRAMEWORK_CREDENTIAL"],
            [Capability.READ, Capability.WRITE, Capability.LIFECYCLE]) as client:
        world = await client.world(1)
        entity = await world.create_entity()
        await world.attach_behaviour(entity, zivid_camera.TYPE_ID)
        print(entity.id)
        await world.lifecycle(LifecycleAction.START)

asyncio.run(setup())
```

Supply YAML settings exported for your camera from Zivid Studio. Set
`FRAMEWORK_CREDENTIAL` to the implementation credential and use the printed entity ID:

```powershell
python -m zivid_plugin --world 1 --entity 1 --settings2d C:/captures/2d.yml --settings3d C:/captures/3d.yml --serial-number YOUR_SERIAL
```

For a vendor file camera, replace `--serial-number` with `--file-camera C:/captures/camera.zfc`.
Omitting both selects the SDK's default connected camera. One process owns one camera
entity; it rejects calls for other entities attached to this behaviour. Only one
implementation of this concrete behaviour can register in a world at a time.
The host controls start/pause/stop. The process renews readiness on lifecycle changes,
unregisters on exit, and leaves persistent entities intact.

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
cargo run -p framework-schema -- generate-python examples/schemas/camera --package-dir examples/bindings/py/examples_camera/src/examples_camera
cargo run -p framework-schema -- generate-python examples/schemas/zivid --package-dir examples/bindings/py/examples_zivid/src/examples_zivid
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
