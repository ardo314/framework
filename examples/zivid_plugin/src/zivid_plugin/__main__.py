"""Register a camera against an existing persistent entity; lifecycle stays host-owned."""

import argparse
import asyncio
from concurrent.futures import ThreadPoolExecutor
from functools import partial
import logging
import os

from typing import Callable, Protocol

from framework_sdk import BehaviourContext, Config, PluginConfig, serve_plugin
from examples_zivid import zivid_camera
from .camera import ZividCamera


class Camera(Protocol):
    def capture_color2d(self) -> bytes: ...
    def capture_zivid_frame(self) -> bytes: ...


class CameraImplementation(zivid_camera.Implementation):
    def __init__(self, camera: Camera, executor: ThreadPoolExecutor, entity_id: int) -> None:
        self.camera = camera
        self.executor = executor
        self.entity_id = entity_id
        self.lock = asyncio.Lock()

    async def _capture(self, ctx: BehaviourContext, operation: Callable[[], bytes]) -> bytes:
        if ctx.entity.id != self.entity_id:
            raise LookupError("this process does not own that camera entity")
        async with self.lock:
            work = asyncio.get_running_loop().run_in_executor(self.executor, operation)
            try:
                return await asyncio.shield(work)
            except asyncio.CancelledError:
                await work
                raise

    async def get_color2d(self, ctx: BehaviourContext) -> bytes:
        return await self._capture(ctx, self.camera.capture_color2d)

    async def get_zivid_frame(self, ctx: BehaviourContext) -> bytes:
        return await self._capture(ctx, self.camera.capture_zivid_frame)


async def serve(args: argparse.Namespace) -> None:
    credential = os.environ["FRAMEWORK_CREDENTIAL"]
    with ThreadPoolExecutor(max_workers=1, thread_name_prefix="zivid") as executor:
        loop = asyncio.get_running_loop()
        camera = await loop.run_in_executor(executor, partial(
            ZividCamera, args.settings2d, args.settings3d, serial_number=args.serial_number,
            file_camera=args.file_camera, max_bytes=args.max_bytes))
        try:
            contract = zivid_camera
            await serve_plugin(contract.bind(CameraImplementation(camera, executor, args.entity)),
                               config=PluginConfig(args.url, credential, args.world,
                                   client_config=Config(max_bulk_bytes=max(1024 * 1024, args.max_bytes + 4096))))
        finally:
            await loop.run_in_executor(executor, camera.close)


def positive(value: str) -> int:
    number = int(value)
    if number <= 0:
        raise argparse.ArgumentTypeError("must be positive")
    return number


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", default="http://127.0.0.1:7760/v2/sessions")
    parser.add_argument("--world", type=positive, default=1)
    parser.add_argument("--entity", type=positive, required=True)
    parser.add_argument("--settings2d", required=True, help="Zivid Settings2D YAML file")
    parser.add_argument("--settings3d", required=True, help="Zivid Settings YAML file")
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--serial-number")
    source.add_argument("--file-camera", help="Zivid .zfc file camera")
    parser.add_argument("--max-bytes", type=positive, default=256 * 1024 * 1024)
    args = parser.parse_args()
    if args.max_bytes > 2 * 1024**3 - 4096:
        parser.error("--max-bytes exceeds the SDK bulk transfer limit")
    try:
        asyncio.run(serve(args))
    except KeyboardInterrupt:
        pass
    except Exception:
        logging.exception("zivid_plugin stopped")
        raise SystemExit(1)


if __name__ == "__main__":
    main()
