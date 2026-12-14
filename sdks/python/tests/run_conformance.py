"""Run the standalone runtime, Python SDK suite and an independent Rust SDK plugin."""

import asyncio
import os
from pathlib import Path
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]


async def run(generated):
    runtime = await asyncio.create_subprocess_exec(
        "cargo", "build", "-p", "framework-runtime", "--bin", "framework-runtime", "--locked", cwd=ROOT)
    if await runtime.wait():
        raise RuntimeError("could not build standalone runtime")
    build = await asyncio.create_subprocess_exec(
        "cargo", "build", "-p", "framework-conformance", "--example", "python_conformance", "--locked", cwd=ROOT)
    if await build.wait():
        raise RuntimeError("could not build Rust conformance host")
    compiler = await asyncio.create_subprocess_exec(
        "cargo", "build", "-p", "framework-schema", "--bin", "framework-schema", "--locked", cwd=ROOT)
    if await compiler.wait():
        raise RuntimeError("could not build schema compiler")
    compiler_path = ROOT / "target/debug" / ("framework-schema.exe" if os.name == "nt" else "framework-schema")
    inputs = ["conformance/rust/tests/fixtures/sdk.framework", "conformance/encoding/values.framework",
              "conformance/schemas/rust/values.framework", "conformance/schemas/python/names.framework",
              "conformance/schemas/linked/types.framework", "conformance/schemas/linked/api.framework",
              "conformance/schemas/linked/device.framework", "conformance/schemas/python/world.framework",
              "conformance/schemas/python/execution.framework", "conformance/schemas/python/streams.framework",
              "conformance/schemas/python/transfers.framework", "conformance/schemas/python/conformance.framework"]
    generate = await asyncio.create_subprocess_exec(
        str(compiler_path), "generate-python", *inputs, "--output", str(Path(generated) / "generated.py"), cwd=ROOT)
    if await generate.wait():
        raise RuntimeError("could not generate Python bindings")
    stale_source = Path(generated) / "stale.framework"
    stale_source.write_text((ROOT / inputs[0]).read_text(encoding="utf-8").replace("value: u64", "value: u32"), encoding="utf-8")
    stale = await asyncio.create_subprocess_exec(
        str(compiler_path), "generate-python", str(stale_source), "--output", str(Path(generated) / "stale.py"), cwd=ROOT)
    if await stale.wait():
        raise RuntimeError("could not generate stale contract fixture")
    target = ROOT / "target/debug/examples" / ("python_conformance.exe" if os.name == "nt" else "python_conformance")
    host = await asyncio.create_subprocess_exec(
        str(target), cwd=ROOT,
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE)
    try:
        url = (await asyncio.wait_for(host.stdout.readline(), 15)).decode().strip()
        if not url.startswith("ws://127.0.0.1:"):
            raise RuntimeError("invalid loopback host startup")
        env = dict(os.environ, FRAMEWORK_TEST_URL=url, FRAMEWORK_BINDINGS_DIR=generated)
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
        host.stdin.write(b"verify\n")
        await host.stdin.drain()
        output, _ = await asyncio.wait_for(host.communicate(), 15)
        print(output.decode(), end="")
        if host.returncode:
            raise RuntimeError("Rust SDK verification failed")
    finally:
        if host.returncode is None:
            host.kill()
            await host.wait()


async def main():
    with tempfile.TemporaryDirectory(prefix="framework-python-bindings-") as directory:
        await run(directory)


if __name__ == "__main__":
    asyncio.run(main())
