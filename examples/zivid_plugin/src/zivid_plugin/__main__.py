"""Ensure the camera schema and entity, attach an implementation and serve it."""

import argparse
import asyncio
from concurrent.futures import ThreadPoolExecutor
from functools import partial
import logging
import os
from pathlib import Path

from typing import Callable, Protocol

from framework_sdk import BehaviourContext, Capability, Client, Config, credential_from_env
from examples_zivid import SCHEMA_SOURCES, zivid_camera
from .camera import CaptureError, ZividCamera


class Camera(Protocol):
    def capture_color2d(self) -> bytes: ...
    def capture_zivid_frame(self) -> bytes: ...


class CameraImplementation(zivid_camera.Implementation):
    def __init__(self, camera: Camera | None, executor: ThreadPoolExecutor, entity_id: int) -> None:
        self.camera = camera
        self.executor = executor
        self.entity_id = entity_id
        self.lock = asyncio.Lock()

    async def _capture(self, ctx: BehaviourContext, operation: Callable[[Camera], bytes]) -> bytes:
        if ctx.entity.id != self.entity_id:
            raise LookupError("this process does not own that camera entity")
        if self.camera is None:
            raise CaptureError("no camera configured")
        async with self.lock:
            work = asyncio.get_running_loop().run_in_executor(self.executor, operation, self.camera)
            try:
                return await asyncio.shield(work)
            except asyncio.CancelledError:
                await work
                raise

    async def get_color2d(self, ctx: BehaviourContext) -> bytes:
        return await self._capture(ctx, lambda camera: camera.capture_color2d())

    async def get_zivid_frame(self, ctx: BehaviourContext) -> bytes:
        return await self._capture(ctx, lambda camera: camera.capture_zivid_frame())


async def serve(args: argparse.Namespace) -> None:
    credential = credential_from_env()
    with ThreadPoolExecutor(max_workers=1, thread_name_prefix="zivid") as executor:
        loop = asyncio.get_running_loop()
        camera = None
        if not args.no_camera:
            camera = await loop.run_in_executor(executor, partial(
                ZividCamera, args.settings2d, args.settings3d, serial_number=args.serial_number,
                file_camera=args.file_camera, max_bytes=args.max_bytes))
        try:
            async with await Client.connect(args.url, credential, [Capability.READ, Capability.WRITE,
                    Capability.INSTALL_SCHEMA, Capability.EXECUTE],
                    config=Config(max_bulk_bytes=max(1024 * 1024, args.max_bytes + 4096))) as client:
                world = await client.world(args.world)
                await world.ensure_schema(SCHEMA_SOURCES)
                key = args.entity_key or f"examples:zivid/camera/{args.serial_number or (f'entity-{args.entity}' if args.entity else 'default')}"
                existing = world.entity(args.entity) if args.entity is not None else None
                if args.adopt_entity_file and Path(args.adopt_entity_file).is_file():
                    legacy_id = int(Path(args.adopt_entity_file).read_text())
                    existing = next((item.address.entity for item in (await world.instances()).behaviours
                                     if item.address.entity.id == legacy_id and item.address.type_id == zivid_camera.TYPE_ID), None)
                entity = await world.get_or_create_entity(key, existing=existing)
                await entity.attach_behaviour(CameraImplementation(camera, executor, entity.id))
                print(f"Zivid attached: world {args.world}, entity {entity.id}", flush=True)
                await client.run()
        finally:
            if camera is not None:
                await loop.run_in_executor(executor, camera.close)


def positive(value: str) -> int:
    number = int(value)
    if number <= 0:
        raise argparse.ArgumentTypeError("must be positive")
    return number


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", default=os.environ.get("FRAMEWORK_URL", "http://127.0.0.1:7760/v2/sessions"))
    parser.add_argument("--world", type=positive, default=os.environ.get("FRAMEWORK_WORLD", "1"))
    entity = parser.add_mutually_exclusive_group()
    entity.add_argument("--entity", type=positive, help="adopt an existing entity")
    entity.add_argument("--adopt-entity-file", help="adopt a previously provisioned Zivid entity")
    parser.add_argument("--entity-key", help="stable application-defined camera key")
    parser.add_argument("--settings2d", help="Zivid Settings2D YAML file")
    parser.add_argument("--settings3d", help="Zivid Settings YAML file")
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--no-camera", action="store_true", help="register without initializing a camera")
    source.add_argument("--serial-number")
    source.add_argument("--file-camera", help="Zivid .zfc file camera")
    parser.add_argument("--max-bytes", type=positive, default=256 * 1024 * 1024)
    args = parser.parse_args()
    if args.no_camera:
        if args.settings2d or args.settings3d:
            parser.error("--no-camera does not accept capture settings")
    elif not args.settings2d or not args.settings3d:
        parser.error("--settings2d and --settings3d are required for camera capture")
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
