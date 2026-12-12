"""Independent installed-SDK plugin killed by the conformance caller.

Only generated schema contracts are shared with the caller; no handler is imported
from the Rust runtime or the caller's implementation.
"""

import asyncio

from framework_sdk import Capability, Client, StreamError
from test_generated import generated
from test_runtime import TOKEN, URL

ROOT = "test:python-conformance@1.0.0/"


async def main():
    types = generated.test_python_conformance_v1_0_0
    async with await Client.connect(URL, TOKEN, [Capability.READ, Capability.WRITE,
                                               Capability.INVOKE, Capability.EXECUTE]) as client:
        world = await client.world(2)
        tasks = set()
        async def process(ctx, asset):
            await types.asset_state.Value(content=asset.content, edition=asset.edition).set(ctx.world, asset.entity)
            verified = await types.checker.Client(ctx.world).verify(asset=asset)
            await types.worker.Committed.source(ctx.world, ROOT + "worker").publish(
                types.values.Notice(entity=asset.entity, content=asset.content, edition=asset.edition))
            async def produce():
                try:
                    sender = await ctx.streams.sender(1)
                    for n in range(100):
                        await sender.send(n)
                    await sender.close()
                except StreamError:
                    pass
            task = asyncio.create_task(produce())
            tasks.add(task)
            def finished(task):
                tasks.discard(task)
                if not task.cancelled():
                    task.result()
            task.add_done_callback(finished)
            return types.values.Output(asset=verified, updates=1)
        async with await types.worker.register(world, dict(process=process)):
            await world.ready()
            print("ready", flush=True)
            await asyncio.Event().wait()


if __name__ == "__main__":
    asyncio.run(main())
