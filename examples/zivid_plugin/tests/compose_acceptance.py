"""Exercise the local Compose stack without using the host's published ports."""

import argparse
from pathlib import Path
import subprocess
import tempfile
import uuid


ROOT = Path(__file__).resolve().parents[3]
PROBE = """
import asyncio
import hashlib
import json
import os
from pathlib import Path
from framework_sdk import Availability, Capability, Client, RemoteError, WorldState
from examples_zivid import zivid_camera

async def main():
    config = json.loads(Path('/data/runtime.local.json').read_text())
    matching = [c for c in config['credentials'] if c['kind'] == 'native'
                and c['worlds'] == [1] and set(c['capabilities']) == {'read', 'write', 'install-schema', 'execute'}]
    assert len(config['credentials']) == 3
    assert len(matching) == 1 and matching[0]['worlds'] == [1]
    token = matching[0]['token']
    native = next(c['token'] for c in config['credentials']
                  if c['kind'] == 'native' and 'invoke' in c['capabilities'])
    async with await Client.connect('http://runtime:7760/v2/sessions', native,
                                    [Capability.READ, Capability.INVOKE]) as client:
        world = await client.world(1)
        instances = [i for i in (await world.instances()).behaviours
                     if i.address.type_id == zivid_camera.TYPE_ID]
        assert len(instances) == 1
        assert instances[0].address.entity.id == int(os.environ['EXPECTED_ENTITY'])
        assert instances[0].availability == Availability.AVAILABLE
        assert (await world.lifecycle()).state == WorldState.RUNNING
        camera = zivid_camera.Client(world, instances[0].address.entity)
        for method in (camera.get_color2d, camera.get_zivid_frame):
            try:
                await method()
            except RemoteError as error:
                assert error.code == 'implementation_error'
            else:
                raise AssertionError('Expected capture error')
    print(hashlib.sha256(token.encode()).hexdigest())

asyncio.run(main())
"""

LEGACY_SETUP = """
import asyncio, json
from pathlib import Path
from framework_sdk import Client, Capability
from examples_zivid import SCHEMA_SOURCES, zivid_camera
async def main():
    config = json.loads(Path('/data/runtime.local.json').read_text())
    token = next(c['token'] for c in config['credentials'] if c['kind'] == 'native' and 'lifecycle' in c['capabilities'])
    async with await Client.connect('http://runtime:7760/v2/sessions', token,
                                    [Capability.READ, Capability.WRITE, Capability.INSTALL_SCHEMA]) as client:
        world = await client.world(1)
        await world.ensure_schema(SCHEMA_SOURCES)
        await world.create_entity()
        entity = await world.create_entity()
        assert entity.id == 2
        await world.attach_behaviour(entity, zivid_camera.TYPE_ID)
        Path('/home/plugin/entity').write_text(str(entity.id))
asyncio.run(main())
"""


def main(legacy: bool) -> None:
    project = f"framework-plugin-test-{uuid.uuid4().hex[:12]}"
    with tempfile.TemporaryDirectory() as directory:
        override = Path(directory) / "ports.yaml"
        override.write_text("services:\n" + "".join(
            f"  {service}:\n    ports: !reset []\n" for service in ("runtime", "nats", "inspector")))
        command = ["docker", "compose", "-p", project, "-f", "compose.yaml",
                   "-f", "compose.plugins.yaml", "-f", str(override)]

        def compose(*args: str, source: str | None = None, capture: bool = False) -> str:
            result = subprocess.run([*command, *args], cwd=ROOT, input=source, text=True,
                                    stdout=subprocess.PIPE if capture else None,
                                    timeout=180, check=True)
            return result.stdout.strip() if capture else ""

        def probe() -> str:
            compose("exec", "-T", "zivid-plugin", "test", "!", "-e", "/data/runtime.local.json")
            expected = compose("run", "--rm", "--no-deps", "-T", "--entrypoint", "python",
                               "--env", f"EXPECTED_ENTITY={2 if legacy else 1}", "activate-world", "-", source=PROBE, capture=True)
            actual = compose("exec", "-T", "zivid-plugin", "python", "-", capture=True,
                             source="import hashlib; from framework_sdk import credential_from_env; print(hashlib.sha256(credential_from_env().encode()).hexdigest())")
            assert actual == expected, "Plugin received the wrong credential"
            return actual

        try:
            if legacy:
                compose("up", "-d", "--no-build", "--wait", "--wait-timeout", "90", "runtime")
                compose("run", "--rm", "--no-deps", "-T", "--entrypoint", "python",
                        "--volume", f"{project}_zivid-config:/home/plugin", "activate-world", "-", source=LEGACY_SETUP)
            compose("up", "-d", "--no-build", "--wait", "--wait-timeout", "90")
            first = probe()
            compose("down", "--timeout", "30")
            compose("up", "-d", "--no-build", "--wait", "--wait-timeout", "90")
            assert probe() == first, "Plugin credential changed after stack recreation"
            print("Compose acceptance passed: healthy services, capture errors, scoped credential and entity persistence.")
        finally:
            compose("down", "--volumes", "--timeout", "30")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--legacy", action="store_true", help="exercise adoption of an existing unkeyed Zivid entity")
    main(parser.parse_args().legacy)
