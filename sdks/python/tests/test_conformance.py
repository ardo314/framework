"""Combined generated APIs, fixture execution and transient-owner replacement."""

import asyncio
from pathlib import Path
import sys
import unittest

from framework_sdk import (Availability, Blob, BusyError, Capability, Client, ClosedError, Config,
                           EntityFilter, HttpError, LifecycleAction, PluginState, RemoteError,
                           StreamError, SubscriptionEnded, ValueError)
from test_generated import generated
from test_runtime import TOKEN, URL
from test_transfers import retry_blob_busy

ROOT = "test:python-conformance@1.0.0/"


@unittest.skipUnless(generated and URL, "run tests/run_conformance.py for combined acceptance")
class ConformanceTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        loop = asyncio.get_running_loop()
        previous = loop.get_exception_handler()
        self.errors, self.tasks = [], []
        loop.set_exception_handler(lambda _, ctx: self.errors.append(ctx))
        async def verify():
            for task in self.tasks:
                if not task.done():
                    task.cancel()
            results = await asyncio.gather(*self.tasks, return_exceptions=True)
            self.assertTrue(all(not isinstance(r, BaseException) or isinstance(r, asyncio.CancelledError)
                                for r in results), results)
            await asyncio.sleep(0)
            loop.set_exception_handler(previous)
            self.assertEqual(self.errors, [], "background conformance task/future failed")
        self.addAsyncCleanup(verify)
        self.controller = await Client.connect(URL, TOKEN, list(Capability))
        self.addAsyncCleanup(self.controller.close)
        self.world = await self.controller.world(2)
        self.types = generated.test_python_conformance_v1_0_0
        await self.world.declare_service(ROOT + "worker")

    async def plugin(self, world_id=2, *, gate=None, config=Config(), fixture=True):
        plugin = await Client.connect(URL, TOKEN, [Capability.READ, Capability.WRITE,
                                                 Capability.INVOKE, Capability.EXECUTE], config=config)
        self.addAsyncCleanup(plugin.close)
        world = plugin.world_with_schemas(world_id, generated.SCHEMAS)
        async def process(ctx, asset):
            # Persist a root before any host collection; Fixture owner independently checks
            # these references and writes its own verification component.
            await self.types.asset_state.Value(content=asset.content, edition=asset.edition).set(ctx.world, asset.entity)
            if fixture:
                asset = await self.types.checker.Client(ctx.world).verify(asset=asset)
            deadline = asyncio.get_running_loop().time() + 5
            while True:
                try:
                    size = 0
                    async for chunk in ctx.world.blobs.read(asset.content):
                        size += len(chunk)
                    break
                except HttpError as error:
                    # Checkpoints can briefly reserve blob storage. This retries
                    # only an immutable read, never the surrounding mutation/call.
                    if error.status != 429 or asyncio.get_running_loop().time() >= deadline:
                        raise
                    await asyncio.sleep(.01)
            if size != len(asset.payload):
                raise ValueError("asset size mismatch")
            await self.types.worker.Committed.source(ctx.world, ROOT + "worker").publish(
                self.types.values.Notice(entity=asset.entity, content=asset.content, edition=asset.edition))
            async def produce():
                try:
                    sender = await ctx.streams.sender(1)
                    if gate is not None:
                        await gate.wait()
                    for n in range(20):
                        await sender.send(asset.edition * 100 + n)
                    await sender.close()
                except StreamError:
                    pass  # Owner loss/stop is expected; application tasks own their cleanup.
            task = asyncio.create_task(produce(), name="conformance-output")
            self.tasks.append(task)
            return self.types.values.Output(asset=asset, updates=1)
        registration = await self.types.worker.register(world, dict(process=process))
        self.addAsyncCleanup(registration.unregister)
        return plugin, world, registration

    async def asset(self, world, edition=1, *, large=True):
        payload = bytes(range(256)) * (8192 if large else 4)
        entity = await world.create_entity()
        self.addAsyncCleanup(world.delete_entity, entity)
        blob = await retry_blob_busy(lambda: world.blobs.upload_bytes(payload))
        return self.types.values.Asset(entity=entity, content=blob, payload=payload, edition=edition)

    async def next(self, feed):
        return await asyncio.wait_for(feed.next(), 5)

    async def assert_remote(self, code, operation):
        with self.assertRaises(RemoteError) as error:
            await operation
        self.assertEqual(error.exception.code, code)

    async def test_http_result_with_stream_blob_events_and_fixture_state_round_trip(self):
        plugin, local, _ = await self.plugin()
        await local.ready()
        caller = await Client.connect(URL, TOKEN, [Capability.READ, Capability.INVOKE],
            config=Config(max_pending=1, max_stream_scopes=1, stream_pending=1))
        self.addAsyncCleanup(caller.close)
        world = await caller.world(2)
        asset = await self.asset(self.world)
        scoped = self.types.values.Asset(entity=world.entity(asset.entity.id), content=Blob(world._scope, asset.content.key),
                                         payload=asset.payload, edition=asset.edition)
        target = self.types.worker.Client(world)
        async with await self.types.worker.Committed.source(world, ROOT + "worker").subscribe() as events:
            async with await world.subscribe_query(filter=EntityFilter(entities=(scoped.entity,)),
                    project=(self.types.asset_state.Value, self.types.verified.Value)) as state:
                for edition in (1, 2):
                    scoped = self.types.values.Asset(entity=scoped.entity, content=scoped.content,
                                                    payload=scoped.payload, edition=edition)
                    try:
                        call = await target.start_call("process", (scoped,))
                    except BusyError:
                        # Bounded operation metadata only: never arguments, payloads or credentials.
                        pending = [(identity, operation,
                                    "control" if identity in caller._control_pending else
                                    "stream" if identity in caller._stream_pending else "ordinary")
                                   for identity, (_, operation, _) in list(caller._pending.items())[:16]]
                        self.fail(f"Mixed call admission failed: edition={edition}, pending={pending}, "
                                  f"scopes={len(caller._streams.scopes)}, "
                                  f"queued stream controls={len(caller._streams.controls)}, "
                                  f"queued execution controls={caller._execution.controls.qsize()}, "
                                  f"HTTP operations={sum(caller._http.active.values())}, "
                                  f"downloads={len(caller._downloads)}")
                    async with call:
                        scope = await call.streams()
                        output = await call.wait()  # Large metadata and a live stream share one result.
                        self.assertEqual(output.asset, scoped)
                        receiver = await scope.receiver(output.updates)
                        self.assertEqual([n async for n in receiver], [edition * 100 + n for n in range(20)])
                        self.assertEqual(await scope.ended(), "completed")
                    event = await self.next(events)
                    self.assertEqual(event.payload, self.types.values.Notice(
                        entity=scoped.entity, content=scoped.content, edition=edition))
                    while True:
                        change = await self.next(state)
                        row = (change.updated + change.added)[0]
                        if row.components[1] == self.types.verified.Value(edition=edition):
                            self.assertEqual(row.components[0], self.types.asset_state.Value(content=scoped.content, edition=edition))
                            break
                    self.assertEqual(caller._streams.scopes, {})
                    await local.instances()  # Fence the callee socket's terminal notification too.
                    self.assertEqual(plugin._streams.scopes, {})
        self.assertFalse(caller._closed, caller.failure)
        self.assertFalse(plugin._closed, plugin.failure)

    async def test_owner_loss_rebinding_keeps_state_and_feeds_without_replaying_work(self):
        old = await asyncio.create_subprocess_exec(sys.executable, "-W", "error",
            str(Path(__file__).with_name("plugin_process.py")),
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
        async def stop():
            if old.returncode is None:
                old.kill()
            await old.communicate()
        self.addAsyncCleanup(stop)
        self.assertEqual((await asyncio.wait_for(old.stdout.readline(), 10)).strip(), b"ready")
        asset = await self.asset(self.world)
        target = self.types.worker.Client(self.world)
        async with await self.types.worker.Committed.source(self.world, ROOT + "worker").subscribe() as events:
            async with await self.world.subscribe_instances() as instances:
                call = await target.start_call("process", (asset,))
                scope = await call.streams()
                result = await call.wait()
                receiver = await scope.receiver(result.updates)
                self.assertEqual((await self.next(events)).payload.edition, 1)
                old.kill()  # Process disappearance, without unregister/Client.close.
                await asyncio.wait_for(old.wait(), 5)
                self.assertEqual(await scope.ended(), "call_ended")
                with self.assertRaises(StreamError):
                    await receiver.recv()
                change = await self.next(instances)
                self.assertEqual(next(s.availability for s in change.snapshot.services if s.type_id == ROOT + "worker"), Availability.UNAVAILABLE)
                self.assertEqual((await self.types.asset_state.Value.get(self.world, asset.entity)).value.edition, 1)
                await self.assert_remote("implementation_unavailable", target.process(asset=asset))
                fresh, replacement, _ = await self.plugin()
                await self.assert_remote("plugin_not_ready", target.process(asset=asset))
                await replacement.ready()
                rebound = self.types.values.Asset(entity=asset.entity, content=asset.content, payload=asset.payload, edition=2)
                async with await target.start_call("process", (rebound,)) as second:
                    new_scope = await second.streams()
                    result = await second.wait()
                    stream = await new_scope.receiver(result.updates)
                    self.assertEqual([n async for n in stream], list(range(200, 220)))
                    self.assertEqual(await new_scope.ended(), "completed")
                event = await self.next(events)
                self.assertEqual((event.sequence, event.payload.edition), (2, 2))
                # The old stream cannot acquire the replacement's endpoint.
                with self.assertRaises(StreamError):
                    await scope.receiver(1)
                self.assertFalse(fresh._closed, fresh.failure)

    async def test_pause_stop_and_fresh_caller_fence_mixed_handles(self):
        world = await self.controller.world(1)
        await world.lifecycle(LifecycleAction.STOP)
        self.addAsyncCleanup(world.lifecycle, LifecycleAction.STOP)
        await world.declare_service(ROOT + "worker")
        gate = asyncio.Event()
        plugin, local, _ = await self.plugin(world_id=1, gate=gate, fixture=False)
        await world.lifecycle(LifecycleAction.START)
        note = await plugin.next_notification()
        await local.report_lifecycle(note.lifecycle_status, PluginState.READY)
        asset = await self.asset(world)
        target = self.types.worker.Client(world)
        async with await self.types.worker.Committed.source(world, ROOT + "worker").subscribe() as events:
            call = await target.start_call("process", (asset,))
            scope = await call.streams()
            result = await call.wait()
            receiver = await scope.receiver(result.updates)
            await self.next(events)
            await world.lifecycle(LifecycleAction.PAUSE)
            await self.assert_remote("world_inactive", target.process(asset=asset))
            gate.set()
            self.assertEqual([n async for n in receiver], list(range(100, 120)))
            await world.lifecycle(LifecycleAction.START)
            await plugin.next_notification()  # Pause, then the new start generation.
            note = await plugin.next_notification()
            await local.report_lifecycle(note.lifecycle_status, PluginState.READY)
            gate.clear()
            call = await target.start_call("process", (asset,))
            scope = await call.streams()
            result = await call.wait()
            receiver = await scope.receiver(result.updates)
            await self.next(events)
            await world.lifecycle(LifecycleAction.STOP)
            self.assertEqual(await scope.ended(), "world_stopped")
            with self.assertRaises(StreamError):
                await receiver.recv()
            await world.lifecycle(LifecycleAction.START)
            await self.assert_remote("plugin_not_ready", target.process(asset=asset))
            gate.set()
        # A caller reconnect requires fresh references/subscriptions even though
        # persistent component data and blob grants survive.
        caller = await Client.connect(URL, TOKEN, [Capability.READ, Capability.INVOKE])
        self.addAsyncCleanup(caller.close)
        old_world = await caller.world(1)
        old_target = self.types.worker.Client(old_world)
        old_asset = self.types.values.Asset(entity=old_world.entity(asset.entity.id),
            content=Blob(old_world._scope, asset.content.key), payload=asset.payload, edition=asset.edition)
        feed = await old_world.subscribe_instances()
        await caller.close()
        with self.assertRaises(SubscriptionEnded):
            await feed.next()
        with self.assertRaises(ClosedError):
            await old_target.process(asset=old_asset)
        fresh = await Client.connect(URL, TOKEN, [Capability.READ, Capability.INVOKE])
        self.addAsyncCleanup(fresh.close)
        rebound = await fresh.world(1)
        with self.assertRaises(ValueError):
            await self.types.worker.Client(rebound).process(asset=asset)
        self.assertEqual((await self.types.asset_state.Value.get(rebound, rebound.entity(asset.entity.id))).value.edition, 1)

    async def test_subscription_and_value_limits_release_capacity_without_running_handlers(self):
        plugin, local, _ = await self.plugin()
        await local.ready()
        caller = await Client.connect(URL, TOKEN, [Capability.READ, Capability.WRITE, Capability.INVOKE],
            config=Config(max_subscriptions=1, max_bulk_bytes=1024 * 1024, max_blob_bytes=1024))
        self.addAsyncCleanup(caller.close)
        world = await caller.world(2)
        first = await world.subscribe_instances()
        with self.assertRaises(BusyError):
            await world.subscribe_query()
        await first.unsubscribe()
        async with await world.subscribe_query() as second:
            self.assertIsNotNone(second.snapshot)
        self.assertEqual(caller._subscriptions.entries, {})
        asset = await self.asset(self.world)
        scoped = self.types.values.Asset(entity=world.entity(asset.entity.id), content=Blob(world._scope, asset.content.key),
                                         payload=asset.payload, edition=asset.edition)
        async with await self.types.worker.Committed.source(world, ROOT + "worker").subscribe() as events:
            with self.assertRaises(ValueError):
                await self.types.worker.Client(world).process(asset=scoped)
            with self.assertRaises(ValueError):
                await world.blobs.upload_bytes(b"x" * 1025)
            # A read barrier and unchanged persistent state establish non-admission.
            self.assertIsNone((await self.types.asset_state.Value.get(self.world, asset.entity)).value)
            self.assertEqual(events.sequence, 0)
        self.assertFalse(caller._closed, caller.failure)
