"""Build a real Rust host, run the Python suite, then verify its write in Rust."""

import asyncio
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[3]


async def main():
    build = await asyncio.create_subprocess_exec(
        "cargo", "build", "-p", "framework-sdk", "--example", "python_conformance", "--locked", cwd=ROOT)
    if await build.wait():
        raise RuntimeError("could not build Rust conformance host")
    target = ROOT / "target/debug/examples" / ("python_conformance.exe" if os.name == "nt" else "python_conformance")
    host = await asyncio.create_subprocess_exec(
        str(target), cwd=ROOT, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE)
    try:
        url = (await asyncio.wait_for(host.stdout.readline(), 15)).decode().strip()
        if not url.startswith("ws://127.0.0.1:"):
            raise RuntimeError("invalid loopback host startup")
        env = dict(os.environ, FRAMEWORK_TEST_URL=url)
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


if __name__ == "__main__":
    asyncio.run(main())
