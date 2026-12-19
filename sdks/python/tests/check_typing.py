"""Strictly type check real generated bindings and positive/negative plugin consumers."""
import json
from pathlib import Path
import subprocess
import sys


def check(directory: str) -> None:
    root = Path(directory)
    consumer = root / "typed_consumer.py"
    config = root / "pyrightconfig.json"
    good = """from framework_sdk import BehaviourContext, ServiceContext, StreamingServiceContext, StreamId, run_plugin
from examples_zivid import zivid_camera
from generated import test_python_execution_v1_0_0 as execution, test_python_world_v1_0_0 as events

class Camera(zivid_camera.Implementation):
    async def get_color2d(self, ctx: BehaviourContext) -> bytes:
        identity: int = ctx.entity.id
        return bytes(identity)
    async def get_zivid_frame(self, ctx: BehaviourContext) -> bytes:
        return bytes(ctx.entity.id)

class Named(execution.named.Implementation):
    async def class_(self, ctx: ServiceContext, count: int, name: str) -> str:
        absent: None = ctx.entity
        return f"{absent}:{count}:{name}"

async def sum_stream(ctx: StreamingServiceContext, data: StreamId[int]) -> int:
    total = 0
    async for value in await ctx.streams.receiver(data):
        total += value
    return total

class Publisher(events.python_publisher.Implementation):
    async def emit(self, ctx: ServiceContext, value: int) -> int:
        await events.python_publisher.Tick.publish(ctx, value)
        return value

def run() -> None:
    run_plugin(zivid_camera.bind(Camera()), execution.named.bind(Named()))
"""
    repo = Path(__file__).resolve().parents[3]
    config.write_text(json.dumps({
        "include": ["generated.py", consumer.name],
        "typeCheckingMode": "strict", "pythonVersion": "3.11",
    }))
    consumer.write_text(good)
    def diagnostics() -> list[dict[str, object]]:
        result = subprocess.run([
            sys.executable, "-m", "pyright", "--project", str(config.resolve()),
            "--pythonpath", sys.executable, "--outputjson",
            str((root / "generated.py").resolve()), str(consumer.resolve()),
            str((root / "native_scaffold.py").resolve()),
            str(repo / "examples/zivid_plugin/src/zivid_plugin"),
            str(repo / "examples/bindings/py/examples_zivid/src/examples_zivid"),
            str(repo / "sdks/python/src/framework_sdk/plugin.py"),
        ],
                                capture_output=True, text=True, check=False)
        if not result.stdout:
            raise AssertionError(result.stderr)
        return json.loads(result.stdout)["generalDiagnostics"]
    errors = diagnostics()
    if errors:
        raise AssertionError(errors)
    consumer.write_text(good + """
class Missing(zivid_camera.Implementation):
    async def get_color2d(self, ctx: BehaviourContext) -> bytes:
        return bytes(ctx.entity.id)

class Wrong(zivid_camera.Implementation):
    async def get_color2d(self, ctx: BehaviourContext) -> str:
        return str(ctx.entity.id)
    async def get_zivid_frame(self, ctx: BehaviourContext) -> bytes:
        return bytes(ctx.entity.id)

def bad() -> None:
    zivid_camera.bind(Missing())

async def wrong_stream(ctx: StreamingServiceContext, data: StreamId[int]) -> None:
    await (await ctx.streams.sender(data)).send("bad")

async def wrong_event(ctx: ServiceContext) -> None:
    await events.python_publisher.Tick.publish(ctx, "bad")
""")
    errors = diagnostics()
    rules = {error.get("rule") for error in errors}
    if not {"reportAbstractUsage", "reportIncompatibleMethodOverride", "reportArgumentType"} <= rules:
        raise AssertionError(errors)
