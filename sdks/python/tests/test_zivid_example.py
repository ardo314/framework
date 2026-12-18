"""Exercise the example's generated contract and handlers against the real runtime."""

import asyncio
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import sys
import unittest

from framework_sdk import Capability, Client, LifecycleAction, RemoteError
from test_runtime import TOKEN, URL

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "examples/zivid_plugin/src"))
from zivid_plugin.__main__ import handlers
from zivid_plugin.bindings import examples_zivid_v1_0_0


class Device:
    def capture(self, method):
        if method == "get-color2d":
            return b"\x89PNG\r\n\x1a\nexample payload"
        return b"test ZDF payload"  # Test double only; vendor encoding is hardware-owned.


@unittest.skipUnless(URL, "run tests/run_conformance.py for runtime acceptance")
class ZividExampleTests(unittest.IsolatedAsyncioTestCase):
    async def test_inherited_png_custom_frame_and_entity_boundary(self):
        contract = examples_zivid_v1_0_0.zivid_camera
        async with await Client.connect(URL, TOKEN, [Capability.READ, Capability.WRITE,
                Capability.EXECUTE, Capability.INVOKE, Capability.LIFECYCLE]) as client:
            world = await client.world(1)
            await world.lifecycle(LifecycleAction.STOP)
            entity = await world.create_entity()
            other = await world.create_entity()
            await world.attach_behaviour(entity, contract.TYPE_ID)
            await world.attach_behaviour(other, contract.TYPE_ID)
            try:
                with ThreadPoolExecutor(max_workers=1) as executor:
                    async with await contract.register(world, handlers(Device(), executor, entity.id)):
                        await world.lifecycle(LifecycleAction.START)
                        await world.ready()
                        camera = contract.Client(world, entity)
                        self.assertEqual(await camera.get_color2d(), Device().capture("get-color2d"))
                        self.assertEqual(await camera.get_zivid_frame(), b"test ZDF payload")
                        with self.assertRaises(RemoteError) as error:
                            await contract.Client(world, other).get_color2d()
                        self.assertEqual(error.exception.code, "implementation_error")
            finally:
                await world.lifecycle(LifecycleAction.STOP)
                await world.delete_entity(entity)
                await world.delete_entity(other)
