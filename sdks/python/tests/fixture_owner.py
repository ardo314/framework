"""Python fixture owner. All setup and verification use this SDK over the runtime API."""
import asyncio
from framework_sdk import Capability, Client, LifecycleAction, Result, StreamId

COUNTER = 'test:sdk@1.0.0/counter'

class FixtureOwner:
    def __init__(self):
        self.tasks = []
        self.registrations = []

    def spawn(self, work):
        task = asyncio.create_task(work)
        task.add_done_callback(lambda t: None if t.cancelled() else t.exception())
        self.tasks.append(task)

    async def start(self, url, token):
        self.client = await Client.connect(url, token, list(Capability))
        async def drain():
            while True:
                await self.client.next_notification()
        self.drain = asyncio.create_task(drain())
        self.drain.add_done_callback(lambda t: None if t.cancelled() else t.exception())
        for handle in (1, 2):
            world = await self.client.world(handle)
            entity = await world.create_entity()
            await world.set_component(entity, COUNTER, {'value': 42})
        world = await self.client.world(2)
        self.world = world
        async def register(concrete, handler):
            await world.declare_service(concrete)
            self.registrations.append(await world.register(concrete, handler))
        async def execution(ctx, method, args):
            if method == 'read': return 42
            if method == 'echo': return args[0]
            if method == 'domain': return Result(False, 'fixture-domain')
            if method in ('nothing', 'unit'): return ()
            if method == 'wait':
                await ctx.cancellation.cancelled()
                return 0
            if method == 'nested':
                return await ctx.world.callable('test:python-execution@1.0.0/worker').call('read')
            raise AssertionError(method)
        await register('test:python-execution@1.0.0/fixture-worker', execution)
        async def emit(ctx, method, args):
            assert method == 'emit'
            await ctx.world.callable('test:python-world@1.0.0/publisher').event('tick').publish(args[0])
            return args[0]
        await register('test:python-world@1.0.0/publisher', emit)
        await world.declare_service('test:python-world@1.0.0/python-publisher')
        self.feed = await world.callable('test:python-world@1.0.0/python-publisher').event('tick').subscribe()
        async def streams(ctx, method, args):
            if method == 'sum':
                return sum([n async for n in await ctx.streams.receiver(args[0])])
            assert method in ('output', 'duplex')
            async def produce():
                sender = await ctx.streams.sender(1)
                if method == 'output':
                    for n in range(args[0]): await sender.send(n)
                else:
                    async with await ctx.world.callable('test:python-streams@1.0.0/worker').start('duplex', (1,)) as call:
                        scope = await call.streams()
                        nested_sender = await scope.sender(1)
                        identity = await call.wait()
                        async def forward():
                            async for n in await ctx.streams.receiver(args[0]): await nested_sender.send(n)
                            await nested_sender.close()
                        task = asyncio.create_task(forward())
                        try:
                            async for n in await scope.receiver(identity): await sender.send(n)
                            await task
                        finally:
                            if not task.done(): task.cancel()
                            await asyncio.gather(task, return_exceptions=True)
                await sender.close()
            self.spawn(produce())
            return StreamId(1)
        await world.declare_service('test:python-streams@1.0.0/worker')
        await register('test:python-streams@1.0.0/fixture-worker', streams)
        async def transfers(ctx, method, args):
            if method == 'echo': return args[0]
            assert method == 'relay'
            return await ctx.world.callable('test:python-transfers@1.0.0/worker').call('echo', args, timeout_ms=10000)
        await register('test:python-transfers@1.0.0/fixture-worker', transfers)
        async def verify_asset(ctx, method, args):
            assert method == 'verify'
            asset = args[0]
            fields = asset.value
            saved = await ctx.world.get_component(fields['entity'], 'test:python-conformance@1.0.0/asset-state')
            assert saved.value == {k: fields[k] for k in ('content', 'edition')}
            await ctx.world.set_component(fields['entity'], 'test:python-conformance@1.0.0/verified', {'edition': fields['edition']})
            return asset
        await register('test:python-conformance@1.0.0/checker', verify_asset)
        await world.lifecycle(LifecycleAction.START)
        await world.ready()

    async def verify(self):
        world = await self.client.world(1)
        assert (await world.get_component(world.entity(1), COUNTER)).value == {'value': (1 << 64) - 1}
        event = await asyncio.wait_for(self.feed.next(), 5)
        assert event.payload == 987654321
        await asyncio.gather(*self.tasks)
        print('Python fixture verified persisted u64 and routed event')

    async def close(self):
        for task in self.tasks:
            if not task.done(): task.cancel()
        await asyncio.gather(*self.tasks, return_exceptions=True)
        self.drain.cancel()
        await asyncio.gather(self.drain, return_exceptions=True)
        await self.client.close()
