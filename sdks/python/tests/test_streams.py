"""Transient codec and real-runtime streaming SDK acceptance."""

import asyncio
import unittest

from framework_sdk import (BusyError, CallValueCodec, Capability, Client, Config, LifecycleAction,
                           Named, PluginState, RemoteError, Some, StreamError, StreamId, ValueCodec, ValueError)
from test_generated import generated
from test_runtime import TOKEN, URL
from test_values import schemas

ROOT = 'test:python-streams@1.0.0/'
U64 = {'kind': 'primitive', 'value': 'u64'}
STREAM = {'kind': 'stream', 'value': U64}


class CallCodecTests(unittest.TestCase):
    def test_explicit_transient_profile_and_handle_admission(self):
        from framework_sdk import Scope
        scope = Scope(1)
        codec = CallValueCodec(schemas(), scope)
        self.assertEqual(codec.encode(STREAM, StreamId(7)), b'\x07')
        decoded = codec.decode(STREAM, b'\x07')
        self.assertEqual((decoded.value, decoded.streams[0].id, decoded.streams[0].element), (7, 7, U64))
        for value in (0, -1, True, 1 << 64):
            with self.subTest(value=value), self.assertRaises(ValueError):
                codec.encode(STREAM, value)
        pair = {'kind': 'tuple', 'value': [STREAM, STREAM]}
        with self.assertRaises(ValueError):
            codec.encode(pair, (1, 1))
        with self.assertRaises(ValueError):
            CallValueCodec(schemas(), scope, max_streams=1).encode(pair, (1, 2))
        with self.assertRaises(ValueError):
            ValueCodec(schemas(), scope).encode(STREAM, 1)
        with self.assertRaises(ValueError):
            ValueCodec(schemas(), scope).decode(STREAM, b'\x01')


@unittest.skipUnless(generated and URL, 'run tests/run_conformance.py for stream acceptance')
class StreamTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        loop = asyncio.get_running_loop()
        previous = loop.get_exception_handler()
        errors = []
        loop.set_exception_handler(lambda _, ctx: errors.append(ctx))
        async def verify():
            await asyncio.sleep(0)
            loop.set_exception_handler(previous)
            self.assertEqual(errors, [], 'background stream task/future failed')
        self.addAsyncCleanup(verify)
        self.controller = await Client.connect(URL, TOKEN, [Capability.READ, Capability.WRITE, Capability.LIFECYCLE])
        self.addAsyncCleanup(self.controller.close)
        self.world = await self.controller.world(1)
        await self.world.lifecycle(LifecycleAction.STOP)
        self.addAsyncCleanup(self.world.lifecycle, LifecycleAction.STOP)
        await self.world.declare_service(ROOT + 'worker')
        self.types = generated.test_python_streams_v1_0_0
        self.tasks = []
        async def finish_tasks():
            for task in self.tasks:
                if not task.done():
                    task.cancel()
            results = await asyncio.gather(*self.tasks, return_exceptions=True)
            self.assertTrue(all(not isinstance(r, BaseException) or isinstance(r, (StreamError, asyncio.CancelledError)) for r in results), results)
        self.addAsyncCleanup(finish_tasks)

    def spawn(self, coroutine):
        task = asyncio.create_task(coroutine)
        task.add_done_callback(lambda t: None if t.cancelled() else t.exception())
        self.tasks.append(task)
        return task

    def handlers(self, gate=None):
        async def sum_values(ctx, values):
            if gate is not None:
                await gate.wait()
            receiver = await ctx.streams.receiver(values)
            total = 0
            async for value in receiver:
                total += value
            return total
        async def output(ctx, count):
            async def produce():
                sender = await ctx.streams.sender(1)
                for value in range(count):
                    await sender.send(value)
                await sender.close()
            self.spawn(produce())
            return StreamId(1)
        async def duplex(ctx, values):
            async def forward():
                sender = await ctx.streams.sender(1)
                receiver = await ctx.streams.receiver(values)
                async for value in receiver:
                    await sender.send(value * 2)
                await sender.close()
            self.spawn(forward())
            return StreamId(1)
        async def nested(ctx):
            async def produce():
                outer = await ctx.streams.sender(1)
                await outer.send(StreamId(2))
                await outer.close()
                child = await ctx.streams.sender(2)
                await child.send(99)
                await child.close()
            self.spawn(produce())
            return StreamId(1)
        async def typed(ctx, input):
            async def forward():
                receiver = await ctx.streams.receiver(input.input.value.value)
                sender = await ctx.streams.sender(2)
                async for point in receiver:
                    await sender.send(self.types.channels.Point(x=point.x + 1))
                await sender.close()
            self.spawn(forward())
            return self.types.channels.Channel(value=StreamId(2))
        async def failed(ctx):
            async def produce():
                sender = await ctx.streams.sender(1)
                await sender.send(None)
                await sender.send(Some(4))
                await sender.fail('source_failed')
            self.spawn(produce())
            return StreamId(1)
        async def hold(ctx, input):
            await ctx.cancellation.cancelled()
            return 0
        async def ping(ctx):
            return 42
        return dict(sum=sum_values, output=output, duplex=duplex, nested=nested, typed=typed,
                    failed=failed, hold=hold, ping=ping)

    async def connect(self, *, config=Config(), self_call=False, gate=None):
        plugin = await Client.connect(URL, TOKEN, [Capability.EXECUTE, Capability.INVOKE] if self_call else [Capability.EXECUTE])
        self.addAsyncCleanup(plugin.close)
        world = plugin.world_with_schemas(1, generated.SCHEMAS)
        registration = await self.types.worker.register(world, self.handlers(gate))
        self.addAsyncCleanup(registration.unregister)
        await self.world.lifecycle(LifecycleAction.START)
        note = await plugin.next_notification()
        await world.report_lifecycle(note.lifecycle_status, PluginState.READY)
        caller = plugin if self_call else await Client.connect(URL, TOKEN, [Capability.INVOKE], config=config)
        if not self_call:
            self.addAsyncCleanup(caller.close)
        remote = caller.world_with_schemas(1, generated.SCHEMAS)
        return caller, self.types.worker.Client(remote), world, registration

    async def test_input_output_duplex_and_generated_nominal_stream_items(self):
        caller, client, _, _ = await self.connect()
        async with await client.start_call('sum', (StreamId(1),)) as call:
            scope = await call.streams()
            sender = await scope.sender(1)
            for value in (1, 2, 3):
                await sender.send(value)
            await sender.close()
            self.assertEqual(await call.wait(), 6)
            self.assertEqual(await scope.ended(), 'completed')
        async with await client.start_call('output', (12,)) as call:
            scope = await call.streams()
            identity = await call.wait()
            receiver = await scope.receiver(identity)
            self.assertEqual([x async for x in receiver], list(range(12)))
            self.assertEqual(await scope.ended(), 'completed')
        async with await client.start_call('duplex', (1,)) as call:
            scope = await call.streams()
            identity = await call.wait()
            sender, receiver = await scope.sender(1), await scope.receiver(identity)
            async def consume():
                return [x async for x in receiver]
            receiving = self.spawn(consume())
            for value in range(20):
                await sender.send(value)
            await sender.close()
            self.assertEqual(await receiving, [2*x for x in range(20)])
        bundle = self.types.channels.Bundle(input=Some(self.types.channels.Channel(value=1)))
        async with await client.start_call('typed', (bundle,)) as call:
            scope = await call.streams()
            channel = await call.wait()
            sender, receiver = await scope.sender(1), await scope.receiver(channel.value)
            await sender.send(self.types.channels.Point(x=9))
            await sender.close()
            self.assertEqual(await receiver.recv(), self.types.channels.Point(x=10))
            with self.assertRaises(StopAsyncIteration):
                await receiver.recv()
        self.assertFalse(caller._closed, caller.failure)

    async def test_nested_channels_survive_parent_eof_and_failure_keeps_prior_items(self):
        caller, client, _, _ = await self.connect()
        async with await client.start_call('nested') as call:
            scope = await call.streams()
            outer = await scope.receiver(await call.wait())
            child_id = await outer.recv()
            with self.assertRaises(StopAsyncIteration):
                await outer.recv()
            child = await scope.receiver(child_id)
            self.assertEqual(await child.recv(), 99)
            with self.assertRaises(StopAsyncIteration):
                await child.recv()
            self.assertEqual(await scope.ended(), 'completed')
        async with await client.start_call('failed') as call:
            scope = await call.streams()
            receiver = await scope.receiver(await call.wait())
            self.assertIsNone(await receiver.recv())
            self.assertEqual(await receiver.recv(), Some(4))
            with self.assertRaises(StreamError) as error:
                await receiver.recv()
            self.assertEqual(error.exception.reason, 'source_failed')
            with self.assertRaises(StopAsyncIteration):
                await receiver.recv()
        self.assertFalse(caller._closed, caller.failure)

    async def test_slow_consumer_blocks_sender_without_blocking_call_cancellation(self):
        gate = asyncio.Event()
        caller, client, _, _ = await self.connect(config=Config(max_pending=1), gate=gate)
        call = await client.start_call('sum', (1,))
        scope = await call.streams()
        sender = await scope.sender(1)
        # Default peer window is eight; none replenishes until the handler pulls.
        for value in range(8):
            await sender.send(value)
        blocked = self.spawn(sender.send(8))
        await self.world.instances()  # A real runtime barrier, with no sleeps.
        self.assertFalse(blocked.done())
        self.assertTrue(await call.cancel())
        with self.assertRaises(StreamError):
            await blocked
        with self.assertRaises(RemoteError):
            await call.wait()
        gate.set()
        self.assertFalse(caller._closed, caller.failure)

    async def test_self_streams_pause_stop_deadline_and_disconnect(self):
        caller, client, plugin_world, registration = await self.connect(self_call=True)
        async with await client.start_call('duplex', (1,)) as call:
            scope = await call.streams()
            receiver = await scope.receiver(await call.wait())
            sender = await scope.sender(1)
            await self.world.lifecycle(LifecycleAction.PAUSE)
            await sender.send(8)
            await sender.close()
            self.assertEqual(await receiver.recv(), 16)
            with self.assertRaises(StopAsyncIteration):
                await receiver.recv()
        await self.world.lifecycle(LifecycleAction.START)
        while True:
            note = await caller.next_notification()
            if note.lifecycle_status.state.value == 1:
                await plugin_world.report_lifecycle(note.lifecycle_status, PluginState.READY)
                break
        call = await client.start_call('hold', (1,), timeout_ms=100)
        scope = await call.streams()
        sender = await scope.sender(1)
        self.assertIn('deadline', await scope.ended())
        with self.assertRaises(RemoteError):
            await call.wait()
        await self.world.lifecycle(LifecycleAction.STOP)
        await self.world.lifecycle(LifecycleAction.START)
        while True:
            note = await caller.next_notification()
            if note.lifecycle_status.state.value == 1:
                try:
                    await plugin_world.report_lifecycle(note.lifecycle_status, PluginState.READY)
                    break
                except RemoteError:
                    pass
        call = await client.start_call('hold', (1,))
        scope = await call.streams()
        await caller.close()
        self.assertEqual(await scope.ended(), 'transport_disconnected')
        with self.assertRaises(StreamError):
            await scope.sender(1)
        registration.active = False

    async def test_runtime_input_output_and_python_fixture_python_duplex(self):
        plugin = await Client.connect(URL, TOKEN, [Capability.EXECUTE])
        self.addAsyncCleanup(plugin.close)
        local = plugin.world_with_schemas(2, generated.SCHEMAS)
        registration = await self.types.worker.register(local, self.handlers())
        self.addAsyncCleanup(registration.unregister)
        await local.ready()
        caller = await Client.connect(URL, TOKEN, [Capability.INVOKE])
        self.addAsyncCleanup(caller.close)
        world = caller.world_with_schemas(2, generated.SCHEMAS)
        fixture = self.types.fixture_worker.Client(world)
        async with await fixture.start_call('sum', (1,)) as call:
            scope = await call.streams()
            sender = await scope.sender(1)
            for n in range(10):
                await sender.send(n)
            await sender.close()
            self.assertEqual(await call.wait(), 45)
        async with await fixture.start_call('output', (10,)) as call:
            scope = await call.streams()
            receiver = await scope.receiver(await call.wait())
            self.assertEqual([x async for x in receiver], list(range(10)))
        async with await fixture.start_call('duplex', (1,)) as call:
            scope = await call.streams()
            receiver = await scope.receiver(await call.wait())
            sender = await scope.sender(1)
            async def collect():
                return [x async for x in receiver]
            output = self.spawn(collect())
            for n in range(20):
                await sender.send(n)
            await sender.close()
            self.assertEqual(await output, [n * 2 for n in range(20)])
            self.assertEqual(await scope.ended(), 'completed')

    async def test_cancelled_receive_wait_preserves_next_item_and_endpoint_is_exclusive(self):
        _, client, _, _ = await self.connect()
        async with await client.start_call('duplex', (1,)) as call:
            scope = await call.streams()
            receiver = await scope.receiver(await call.wait())
            with self.assertRaises(ValueError):
                await scope.receiver(1)
            sender = await scope.sender(1)
            waiting = asyncio.create_task(receiver.recv())
            await self.world.instances()
            waiting.cancel()
            with self.assertRaises(asyncio.CancelledError):
                await waiting
            await sender.send(9)
            self.assertEqual(await receiver.recv(), 18)
            await sender.close()
            with self.assertRaises(StopAsyncIteration):
                await receiver.recv()

    async def test_drop_endpoint_cancels_returned_stream_and_live_owner_loss_is_terminal(self):
        import gc
        caller, client, plugin_world, registration = await self.connect()
        call = await client.start_call('output', (100,))
        scope = await call.streams()
        receiver = await scope.receiver(await call.wait())
        del receiver
        gc.collect()
        self.assertEqual(await scope.ended(), 'local_cancelled')
        # A returned result does not authorize replay or survive publisher disconnect.
        call = await client.start_call('output', (100,))
        scope = await call.streams()
        receiver = await scope.receiver(await call.wait())
        await plugin_world._client.close()
        registration.active = False
        self.assertEqual(await scope.ended(), 'call_ended')
        with self.assertRaises(StreamError):
            await receiver.recv()
        fresh = await Client.connect(URL, TOKEN, [Capability.INVOKE])
        self.addAsyncCleanup(fresh.close)
        self.assertFalse(fresh._streams.scopes)
        self.assertFalse(caller._closed, caller.failure)

    async def test_complete_endpoints_leave_context_without_cancelling_eof_ack(self):
        _, client, _, _ = await self.connect()
        async with await client.start_call('output', (1,)) as call:
            scope = await call.streams()
            receiver = await scope.receiver(await call.wait())
            self.assertEqual(await receiver.recv(), 0)
            with self.assertRaises(StopAsyncIteration):
                await receiver.recv()
        self.assertEqual(await scope.ended(), 'completed')

    async def test_unregistration_preserves_admitted_output_and_stop_ends_returned_channels(self):
        caller, client, _, registration = await self.connect()
        call = await client.start_call('output', (3,))
        scope = await call.streams()
        receiver = await scope.receiver(await call.wait())
        await registration.unregister()
        self.assertEqual([x async for x in receiver], [0, 1, 2])
        self.assertEqual(await scope.ended(), 'completed')
        with self.assertRaises(RemoteError):
            await client.ping()
        self.assertFalse(caller._closed, caller.failure)

    async def test_stop_after_method_result_aborts_the_remaining_streams(self):
        caller, client, _, _ = await self.connect()
        call = await client.start_call('output', (100,))
        scope = await call.streams()
        receiver = await scope.receiver(await call.wait())
        await self.world.lifecycle(LifecycleAction.STOP)
        self.assertEqual(await scope.ended(), 'world_stopped')
        with self.assertRaises(StreamError):
            await receiver.recv()
        self.assertFalse(caller._closed, caller.failure)
