"""Register a camera against an existing persistent entity; lifecycle stays host-owned."""

import argparse
import asyncio
from concurrent.futures import ThreadPoolExecutor
from functools import partial
import logging
import os

from framework_sdk import Capability, Client, Config, PluginState
from .bindings import examples_zivid_v1_0_0
from .camera import ZividCamera


def handlers(camera, executor, entity_id):
    # The lock also bounds submission to the device thread. If a call is cancelled,
    # its device operation must finish before another capture can enter the queue.
    lock = asyncio.Lock()

    async def capture(ctx, method):
        if ctx.entity is None or ctx.entity.id != entity_id:
            raise LookupError("this process does not own that camera entity")
        async with lock:
            work = asyncio.get_running_loop().run_in_executor(executor, camera.capture, method)
            try:
                return await asyncio.shield(work)
            except asyncio.CancelledError:
                await work
                raise

    async def color(ctx):
        return await capture(ctx, "get-color2d")

    async def frame(ctx):
        return await capture(ctx, "get-zivid-frame")

    return {"get-color2d": color, "get-zivid-frame": frame}


async def serve(args):
    credential = os.environ["FRAMEWORK_CREDENTIAL"]
    with ThreadPoolExecutor(max_workers=1, thread_name_prefix="zivid") as executor:
        loop = asyncio.get_running_loop()
        camera = await loop.run_in_executor(executor, partial(
            ZividCamera, args.settings2d, args.settings3d, serial_number=args.serial_number,
            file_camera=args.file_camera, max_bytes=args.max_bytes))
        try:
            async with await Client.connect(args.url, credential, [Capability.READ, Capability.EXECUTE],
                                            config=Config(max_bulk_bytes=max(1024 * 1024, args.max_bytes + 4096))) as client:
                world = await client.world(args.world)
                contract = examples_zivid_v1_0_0.zivid_camera
                async with await contract.register(world, handlers(camera, executor, args.entity)):
                    await world.ready()
                    print(f"Registered zivid-camera for entity {args.entity}", flush=True)
                    while True:
                        notification = await client.next_notification()
                        if notification.world == args.world and notification.operation == 100:
                            await world.report_lifecycle(notification.lifecycle_status, PluginState.READY)
        finally:
            await loop.run_in_executor(executor, camera.close)


def positive(value):
    number = int(value)
    if number <= 0:
        raise argparse.ArgumentTypeError("must be positive")
    return number


def main():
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
