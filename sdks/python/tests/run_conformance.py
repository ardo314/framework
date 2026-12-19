"""Run the standalone runtime, Python SDK suite and its Python fixture owner."""

import asyncio
import os
from pathlib import Path
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]


async def run(generated):
    if not os.environ.get("FRAMEWORK_RUNTIME_BIN"):
        runtime = await asyncio.create_subprocess_exec(
            "cargo", "build", "-p", "framework-runtime", "--bin", "framework-runtime", "--locked", cwd=ROOT)
        if await runtime.wait():
            raise RuntimeError("could not build standalone runtime")
    if not os.environ.get("FRAMEWORK_SCHEMA_BIN"):
        compiler = await asyncio.create_subprocess_exec(
            "cargo", "build", "-p", "framework-schema", "--bin", "framework-schema", "--locked", cwd=ROOT)
        if await compiler.wait():
            raise RuntimeError("could not build schema compiler")
    compiler_path = Path(os.environ.get("FRAMEWORK_SCHEMA_BIN", str(ROOT / "target/debug" / ("framework-schema.exe" if os.name == "nt" else "framework-schema"))))
    inputs = ["sdks/python/tests/fixtures/sdk.framework", "sdks/python/tests/fixtures/encoding/values.framework",
              "sdks/python/tests/fixtures/rust/values.framework", "sdks/python/tests/fixtures/python/names.framework",
              "sdks/python/tests/fixtures/linked/types.framework", "sdks/python/tests/fixtures/linked/api.framework",
              "sdks/python/tests/fixtures/linked/device.framework", "sdks/python/tests/fixtures/python/world.framework",
              "sdks/python/tests/fixtures/python/execution.framework", "sdks/python/tests/fixtures/python/streams.framework",
              "sdks/python/tests/fixtures/python/transfers.framework", "sdks/python/tests/fixtures/python/conformance.framework",
              "examples/schemas/zivid"]
    generate = await asyncio.create_subprocess_exec(
        str(compiler_path), "generate-python", *inputs, "--output", str(Path(generated) / "generated.py"), cwd=ROOT)
    if await generate.wait():
        raise RuntimeError("could not generate Python bindings")
    linked = [ROOT / f"sdks/python/tests/fixtures/linked/{name}.framework" for name in ("types", "api", "device")]
    distributions = Path(generated) / "distributions"
    package = await asyncio.create_subprocess_exec(
        str(compiler_path), "generate-python", str(linked[-1]), *(str(p) for p in linked[:-1]),
        "--recursive-dir", str(distributions), cwd=ROOT)
    if await package.wait():
        raise RuntimeError("could not generate independent Python packages")
    # The SDK is already installed in the test environment. Install all three
    # generated distributions into the isolated fixture directory.
    install = await asyncio.create_subprocess_exec(
        sys.executable, "-m", "pip", "install", "--no-deps", "--target", generated,
        *(str(distributions / "py" / f"demo_{source.stem}") for source in linked), cwd=ROOT)
    if await install.wait():
        raise RuntimeError("could not install independent Python packages")
    scaffold = await asyncio.create_subprocess_exec(
        str(compiler_path), "scaffold-python", "examples/schemas/zivid", "--output",
        str(Path(generated) / "native_scaffold.py"), cwd=ROOT)
    if await scaffold.wait():
        raise RuntimeError("could not generate native Python scaffold")
    from check_typing import check
    await asyncio.to_thread(check, generated)
    stale_source = Path(generated) / "stale.framework"
    stale_source.write_text((ROOT / inputs[0]).read_text(encoding="utf-8").replace("value: u64", "value: u32"), encoding="utf-8")
    stale = await asyncio.create_subprocess_exec(
        str(compiler_path), "generate-python", str(stale_source), "--output", str(Path(generated) / "stale.py"), cwd=ROOT)
    if await stale.wait():
        raise RuntimeError("could not generate stale contract fixture")
    import json
    from fixture_owner import FixtureOwner
    from test_runtime import TOKEN, READ_TOKEN
    runtime_bin = os.environ.get("FRAMEWORK_RUNTIME_BIN", str(ROOT / "target/debug" / ("framework-runtime.exe" if os.name == "nt" else "framework-runtime")))
    owner = FixtureOwner()
    runtime_dir = tempfile.TemporaryDirectory(prefix="framework-python-runtime-")
    config_path = Path(runtime_dir.name) / "runtime.json"
    sources = [str((ROOT / path).resolve()) for path in inputs]
    config_path.write_text(json.dumps({"version": 1, "listen": "127.0.0.1:0", "data_dir": "data",
        "worlds": [{"schemas": sources}, {"schemas": sources}],
        "credentials": [
            {"token": TOKEN, "kind": "native", "worlds": [1, 2], "capabilities": ["read", "write", "install-schema", "execute", "lifecycle", "invoke"]},
            {"token": READ_TOKEN, "kind": "native", "worlds": [1], "capabilities": ["read"]}]}), encoding="utf-8")
    from nats_fixture import configure
    broker = await configure(runtime_bin, config_path)
    host = await asyncio.create_subprocess_exec(runtime_bin, "serve", "--config", str(config_path), "--shutdown-stdin",
        cwd=ROOT, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE)
    try:
        url = (await asyncio.wait_for(host.stdout.readline(), 15)).decode().strip()
        if not url.startswith(("ws://127.0.0.1:", "http://127.0.0.1:")):
            raise RuntimeError("invalid loopback host startup")
        await owner.start(url, TOKEN)
        env = dict(os.environ, FRAMEWORK_TEST_URL=url, FRAMEWORK_BINDINGS_DIR=generated, FRAMEWORK_SCHEMA_BIN=str(compiler_path))
        # Exercise the installed distribution rather than importing the source tree.
        env.pop("PYTHONPATH", None)
        suite = await asyncio.create_subprocess_exec(
            sys.executable, "-W", "error", "-m", "unittest", "discover", "-s", "sdks/python/tests", "-v",
            cwd=ROOT, env=env)
        try:
            result = await asyncio.wait_for(suite.wait(), 120)
        finally:
            if suite.returncode is None:
                suite.kill()
                await suite.wait()
        if result:
            raise RuntimeError("Python conformance suite failed")
        await owner.verify()
        await owner.close()
        host.stdin.write(b"stop\n")
        await host.stdin.drain()
        await asyncio.wait_for(host.wait(), 15)
        if host.returncode:
            raise RuntimeError("runtime shutdown failed")
    finally:
        if hasattr(owner, "client"):
            await owner.close()
        if host.returncode is None:
            host.kill()
            await host.wait()
        if broker is not None and broker.returncode is None:
            broker.kill()
            await broker.wait()
        runtime_dir.cleanup()


async def main():
    with tempfile.TemporaryDirectory(prefix="framework-python-bindings-") as directory:
        await run(directory)


if __name__ == "__main__":
    asyncio.run(main())
