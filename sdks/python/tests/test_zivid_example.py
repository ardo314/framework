"""Exercise the example's generated contract and handlers against the real runtime."""

import asyncio
from concurrent.futures import ThreadPoolExecutor
from importlib.metadata import requires
from pathlib import Path
import sys
import unittest

from framework_sdk import Availability, Capability, Client, LifecycleAction, PluginConfig, RemoteError, ServiceContext, serve_plugin
from test_runtime import TOKEN, URL
from test_generated import generated

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "examples/zivid_plugin/src"))
from zivid_plugin.__main__ import CameraImplementation
from examples_zivid import zivid_camera
import examples_camera
import examples_zivid


class Device:
    def capture_color2d(self):
        return b"\x89PNG\r\n\x1a\nexample payload"

    def capture_zivid_frame(self):
        return b"test ZDF payload"  # Test double only; vendor encoding is hardware-owned.


@unittest.skipUnless(URL, "run tests/run_conformance.py for runtime acceptance")
class ZividExampleTests(unittest.IsolatedAsyncioTestCase):
    def test_independently_installed_camera_contract(self):
        self.assertIn("examples-camera==1.0.0", requires("examples-zivid"))
        self.assertIs(examples_zivid.linked.examples_camera_v1_0_0.color2d, examples_camera.color2d)
        self.assertEqual(examples_zivid.SCHEMAS.fingerprint(examples_camera.PACKAGE_ID),
                         examples_camera.PACKAGE_FINGERPRINT)

    async def test_inherited_png_custom_frame_and_entity_boundary(self):
        contract = zivid_camera
        named = generated.test_python_execution_v1_0_0.named

        class Named(named.Implementation):
            async def class_(self, ctx: ServiceContext, count: int, name: str) -> str:
                if ctx.entity is not None:
                    raise AssertionError('service context has an entity')
                return f'{count}:{name}'
        async with await Client.connect(URL, TOKEN, [Capability.READ, Capability.WRITE,
                Capability.EXECUTE, Capability.INVOKE, Capability.LIFECYCLE]) as client:
            world = await client.world(1)
            await world.lifecycle(LifecycleAction.STOP)
            entity = await world.create_entity()
            other = await world.create_entity()
            await world.attach_behaviour(entity, contract.TYPE_ID)
            await world.attach_behaviour(other, contract.TYPE_ID)
            await world.declare_service(named.TYPE_ID)
            try:
                with ThreadPoolExecutor(max_workers=1) as executor:
                    async def available(expected):
                        async with asyncio.timeout(5):
                            while True:
                                instances = await world.instances()
                                if any(item.address.entity == entity and item.availability == expected
                                       for item in instances.behaviours):
                                    return
                                await asyncio.sleep(.02)

                    async def call_when_ready(method):
                        async with asyncio.timeout(5):
                            while True:
                                try:
                                    return await method()
                                except RemoteError as error:
                                    if error.code not in ("plugin_not_ready", "implementation_unavailable"):
                                        raise
                                    await asyncio.sleep(.02)

                    stop = asyncio.Event()
                    task = asyncio.create_task(serve_plugin(
                        contract.bind(CameraImplementation(Device(), executor, entity.id)),
                        named.bind(Named()), config=PluginConfig(URL, TOKEN), stop=stop))
                    try:
                        await world.lifecycle(LifecycleAction.START)
                        await available(Availability.AVAILABLE)
                        camera = contract.Client(world, entity)
                        service = named.Client(world)
                        self.assertEqual(await call_when_ready(lambda: service.class_(self_=3, cls_='ok')), '3:ok')
                        self.assertEqual(await call_when_ready(camera.get_color2d), Device().capture_color2d())
                        self.assertEqual(await call_when_ready(camera.get_zivid_frame), b"test ZDF payload")
                        with self.assertRaises(RemoteError) as error:
                            await contract.Client(world, other).get_color2d()
                        self.assertEqual(error.exception.code, "implementation_error")
                        await world.lifecycle(LifecycleAction.STOP)
                        await world.lifecycle(LifecycleAction.START)
                        await available(Availability.AVAILABLE)
                        self.assertEqual(await call_when_ready(camera.get_zivid_frame), b"test ZDF payload")
                    finally:
                        stop.set()
                        await asyncio.wait_for(task, 5)
                    await available(Availability.UNAVAILABLE)
            finally:
                await world.lifecycle(LifecycleAction.STOP)
                await world.delete_entity(entity)
                await world.delete_entity(other)
                await world.remove_service(named.TYPE_ID)
