import asyncio
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import AsyncMock, patch

from zivid_plugin.camera import CaptureError, ZividCamera
from zivid_plugin.__main__ import CameraImplementation, serve

PNG = b"\x89PNG\r\n\x1a\nencoded-image"


class Frame:
    def __init__(self, content):
        self.content = content

    def __enter__(self):
        return self

    def __exit__(self, *_):
        pass

    def image_rgba_srgb(self):
        return self

    def save(self, path):
        Path(path).write_bytes(self.content)


class CameraTests(unittest.TestCase):
    def test_vendor_capture_settings_encodings_limits_and_cleanup(self):
        from unittest.mock import MagicMock
        vendor = MagicMock()
        camera = vendor.Application.return_value.connect_camera.return_value
        camera.capture_2d.return_value = Frame(PNG)
        camera.capture_2d_3d.return_value = Frame(b"native-zdf")
        with patch.dict("sys.modules", zivid=vendor):
            device = ZividCamera("2d.yml", "3d.yml", serial_number="serial")
            vendor.Application.return_value.connect_camera.assert_called_once_with(serial_number="serial")
            vendor.Settings2D.load.assert_called_once_with("2d.yml")
            vendor.Settings.load.assert_called_once_with("3d.yml")
            self.assertEqual(device.capture_color2d(), PNG)
            self.assertEqual(device.capture_zivid_frame(), b"native-zdf")
            device.max_bytes = 1
            with self.assertRaises(CaptureError):
                device.capture_color2d()
            device.max_bytes = 1024
            camera.capture_2d.return_value = Frame(b"invalid png")
            with self.assertRaises(CaptureError):
                device.capture_color2d()
            camera.capture_2d.side_effect = RuntimeError("device offline")
            with self.assertRaises(CaptureError):
                device.capture_color2d()
            device.close()
            camera.__exit__.assert_called_once()
            vendor.Application.return_value.__exit__.assert_called_once()


class HandlerTests(unittest.IsolatedAsyncioTestCase):
    async def test_camera_free_registration_does_not_initialize_vendor(self):
        args = SimpleNamespace(no_camera=True, entity=1, world=1, url="http://localhost:7760/v2/sessions",
                               max_bytes=1024, entity_key=None, serial_number=None, adopt_entity_file=None)
        entity = SimpleNamespace(id=1, attach_behaviour=AsyncMock())
        world = SimpleNamespace(entity=lambda _: entity, ensure_schema=AsyncMock(), get_or_create_entity=AsyncMock(return_value=entity))
        client = AsyncMock()
        client.__aenter__.return_value = client
        client.world.return_value = world
        with patch.dict("os.environ", FRAMEWORK_CREDENTIAL="test"), \
                patch("zivid_plugin.__main__.ZividCamera") as constructor, \
                patch("zivid_plugin.__main__.Client.connect", new_callable=AsyncMock, return_value=client):
            await serve(args)
            constructor.assert_not_called()
            world.ensure_schema.assert_awaited_once()
            world.get_or_create_entity.assert_awaited_once()
            entity.attach_behaviour.assert_awaited_once()
            client.run.assert_awaited_once()

        context = SimpleNamespace(entity=SimpleNamespace(id=1))
        with ThreadPoolExecutor(max_workers=1) as executor:
            implementation = CameraImplementation(None, executor, 1)
            for method in (implementation.get_color2d, implementation.get_zivid_frame):
                with self.assertRaisesRegex(CaptureError, "no camera configured"):
                    await method(context)

    async def test_cancelled_capture_finishes_before_next_device_operation(self):
        entered, release = threading.Event(), threading.Event()
        calls = []

        class Camera:
            def capture_color2d(self):
                return self.capture("get-color2d")

            def capture_zivid_frame(self):
                return self.capture("get-zivid-frame")

            def capture(self, method):
                calls.append(method)
                entered.set()
                release.wait(5)
                return PNG

        context = SimpleNamespace(entity=SimpleNamespace(id=1))
        with ThreadPoolExecutor(max_workers=1) as executor:
            registered = CameraImplementation(Camera(), executor, 1)
            first = asyncio.create_task(registered.get_color2d(context))
            try:
                self.assertTrue(await asyncio.to_thread(entered.wait, 2))
                first.cancel()
                second = asyncio.create_task(registered.get_zivid_frame(context))
                await asyncio.sleep(.01)
                self.assertEqual(calls, ["get-color2d"])
            finally:
                release.set()
            with self.assertRaises(asyncio.CancelledError):
                await first
            self.assertEqual(await second, PNG)
            self.assertEqual(calls, ["get-color2d", "get-zivid-frame"])
