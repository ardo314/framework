"""Local real broker using only the runtime CLI and NATS configuration contract."""
import asyncio
import json
import os
from pathlib import Path
import socket


def port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


async def configure(runtime_bin, config_path):
    seed = config_path.parent / "nats-seed.json"
    init = await asyncio.create_subprocess_exec(runtime_bin, "init-nats", "--config", str(seed),
                                               stdout=asyncio.subprocess.DEVNULL)
    if await init.wait():
        raise RuntimeError("could not initialize NATS fixture")
    nats = json.loads(seed.read_text(encoding="utf-8"))["nats"]
    native_port, websocket_port = port(), port()
    nats.update(url=f"nats://127.0.0.1:{native_port}", browser_url=f"ws://127.0.0.1:{websocket_port}")
    config = json.loads(config_path.read_text(encoding="utf-8"))
    config["nats"] = nats
    config_path.write_text(json.dumps(config), encoding="utf-8")
    broker_config = config_path.parent / "nats.conf"
    with broker_config.open("wb") as output:
        builder = await asyncio.create_subprocess_exec(runtime_bin, "nats-config", "--config", str(config_path), stdout=output)
        if await builder.wait():
            raise RuntimeError("could not generate broker configuration")
    broker = await asyncio.create_subprocess_exec(os.environ.get("NATS_SERVER_BIN", "nats-server"), "-c", str(broker_config),
                                                  stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.DEVNULL)
    try:
        async with asyncio.timeout(5):
            while True:
                try:
                    _, writer = await asyncio.open_connection("127.0.0.1", native_port)
                    writer.close()
                    await writer.wait_closed()
                    return broker
                except OSError:
                    await asyncio.sleep(.01)
    except BaseException:
        broker.kill()
        await broker.wait()
        raise
