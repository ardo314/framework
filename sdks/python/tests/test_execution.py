"""Inline Python execution, cancellation, ownership and runtime contract."""

import asyncio
import gc
import unittest

from framework_sdk import (
    BusyError, Capability, Client, Config, LifecycleAction, RemoteError,
    PluginState, Result, ValueError,
)
from test_generated import generated, stale
from test_runtime import TOKEN, URL

ROOT = "test:python-execution@1.0.0/"
WORKER = ROOT + "worker"
DEVICE = ROOT + "device"
RUST = ROOT + "fixture-worker"


def handlers(value=7, *, started=None, finish=None):
    async def read(context):
        return value if context.entity is None else context.entity.id
    async def echo(context, value):
        return value
    async def domain(context):
        return Result(False, "python-domain")
    async def nothing(context):
        return None
    async def unit(context):
        return ()
    async def wait(context):
        if started is not None:
            started.set()
        await context.cancellation.cancelled()
        if finish is not None:
            finish.set()
        return 0
    async def nested(context):
        return await context.world.callable(WORKER).call("read")
    async def fail(context):
        raise RuntimeError("private implementation details must not cross the wire")
    async def move(context, point):
        return type(point)(x=point.x + 1.0, y=point.y + 2.0)
    async def count(context, value):
        return type(value)(value=value.value + 1)
    return dict(read=read, echo=echo, domain=domain, nothing=nothing, unit=unit, wait=wait,
                nested=nested, fail=fail, move=move, count=count)


@unittest.skipUnless(generated and URL, "run tests/run_conformance.py for execution acceptance")
class ExecutionTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        loop = asyncio.get_running_loop()
        previous_handler = loop.get_exception_handler()
        errors = []
        loop.set_exception_handler(lambda _, context: errors.append(context))
        async def verify_no_background_errors():
            await asyncio.sleep(0)
            loop.set_exception_handler(previous_handler)
            self.assertEqual(errors, [], "background execution task/future failed")
        self.addAsyncCleanup(verify_no_background_errors)
        self.controller = await Client.connect(URL, TOKEN, [Capability.READ, Capability.WRITE,
                                                           Capability.LIFECYCLE, Capability.INVOKE])
        self.addAsyncCleanup(self.controller.close)
        self.world = await self.controller.world(1)
        await self.world.lifecycle(LifecycleAction.STOP)
        self.addAsyncCleanup(self.world.lifecycle, LifecycleAction.STOP)
        await self.world.declare_service(WORKER)
        self.schema = generated.test_python_execution_v1_0_0

    async def plugin(self, capabilities=(Capability.EXECUTE,), config=Config(), world_id=1):
        client = await Client.connect(URL, TOKEN, capabilities, config=config)
        self.addAsyncCleanup(client.close)
        return client, client.world_with_schemas(world_id, generated.SCHEMAS)

    async def start(self, world):
        await self.world.lifecycle(LifecycleAction.START)
        # A lifecycle report is explicit and may race notification delivery: the
        # registration reply/notification supply its connection's latest generation.
        notification = await asyncio.wait_for(world._client.next_notification(), 2)
        await world.report_lifecycle(notification.lifecycle_status, PluginState.READY)

    async def test_generated_values_dynamic_calls_and_stateless_behaviour_context(self):
        plugin, world = await self.plugin([Capability.EXECUTE, Capability.INVOKE])
        registration = await self.schema.worker.register(world, handlers())
        self.addAsyncCleanup(registration.unregister)
        client = self.schema.worker.Client(self.world)
        with self.assertRaises(RemoteError) as error:
            await client.read()
        self.assertEqual(error.exception.code, "world_inactive")
        await self.start(world)
        self.assertEqual(await client.read(), 7)
        self.assertEqual(await client.echo(value=b"hello" * 1000), b"hello" * 1000)
        self.assertEqual(await client.domain(), Result(False, "python-domain"))
        self.assertIsNone(await client.nothing())
        self.assertEqual(await client.unit(), ())
        point = self.schema.values.Point(x=1.0, y=2.0)
        self.assertEqual(await client.move(point=point), self.schema.values.Point(x=2.0, y=4.0))
        self.assertEqual(await client.count(value=self.schema.values.Count(value=8)), self.schema.values.Count(value=9))
        self.assertEqual(await client.nested(), 7)  # self-call must not block the reader
        with self.assertRaises(RemoteError) as error:
            await client.fail()
        self.assertEqual(error.exception.code, "implementation_error")
        self.assertNotIn("private", error.exception.message)
        entity = await self.world.create_entity()
        await self.world.attach_behaviour(entity, DEVICE)
        behaviour_handlers = {name: fn for name, fn in handlers().items() if name not in ("move", "count")}
        async def direct(context, value):
            self.assertEqual(context.entity.id, entity.id)
            return value + 1
        behaviour_handlers["direct"] = direct
        other = await self.schema.device.register(world, behaviour_handlers)
        self.addAsyncCleanup(other.unregister)
        # Registration joins the same ready execution connection without resetting it.
        device = self.schema.device.Client(self.world, entity)
        self.assertEqual(await device.read(), entity.id)
        self.assertEqual(await device.direct(value=99), 100)
        async def keyword(context, self_value, cls_value):
            return f"{self_value}:{cls_value}"
        await self.world.declare_service(self.schema.named.TYPE_ID)
        named = await self.schema.named.register(world, {"class": keyword})
        self.addAsyncCleanup(named.unregister)
        self.assertEqual(await self.schema.named.Client(self.world).class_(self_=3, cls_="ok"), "3:ok")
        with self.assertRaises(ValueError):
            self.schema.device.Client(self.world)
        with self.assertRaises(ValueError):
            self.world.callable(self.schema.derived.TYPE_ID)

    async def test_python_to_fixture_and_fixture_to_python_nested_calls_without_read(self):
        plugin, local = await self.plugin(world_id=2)
        async with await Client.connect(URL, TOKEN, [Capability.READ, Capability.WRITE, Capability.INVOKE]) as client:
            world = await client.world(2)
            await world.declare_service(WORKER)
            registration = await self.schema.worker.register(local, handlers(91))
            self.addAsyncCleanup(registration.unregister)
            await local.ready()  # Running request is supplied by registration's reply.
            fixture = self.schema.fixture_worker.Client(world)
            self.assertEqual(await fixture.read(), 42)
            self.assertEqual(await fixture.echo(value=b"fixture"), b"fixture")
            self.assertEqual(await fixture.domain(), Result(False, "fixture-domain"))
            self.assertEqual(await fixture.nested(), 91)  # caller -> fixture -> implementation

    async def test_cancellation_deadline_local_timeout_and_wait_withdrawal(self):
        started, finished = asyncio.Event(), asyncio.Event()
        plugin, world = await self.plugin()
        registration = await self.schema.worker.register(world, handlers(started=started, finish=finished))
        self.addAsyncCleanup(registration.unregister)
        await self.start(world)
        target = self.world.callable(WORKER)
        call = await target.start("wait")
        await asyncio.wait_for(started.wait(), 2)
        self.assertTrue(await call.cancel())
        with self.assertRaises(RemoteError) as error:
            await call.wait()
        self.assertEqual(error.exception.code, "cancelled")
        await asyncio.wait_for(finished.wait(), 2)
        started.clear()
        finished.clear()
        call = await target.start("wait", timeout_ms=100)
        with self.assertRaises(RemoteError) as error:
            await call.wait()
        self.assertEqual(error.exception.code, "deadline_exceeded")
        await asyncio.wait_for(finished.wait(), 2)
        started.clear()
        finished.clear()
        task = asyncio.create_task(target.call("wait"))
        await asyncio.wait_for(started.wait(), 2)
        task.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await task
        await asyncio.wait_for(finished.wait(), 2)
        async with await Client.connect(URL, TOKEN, [Capability.INVOKE], config=Config(request_timeout=0.1)) as timed:
            local = timed.world_with_schemas(1, generated.SCHEMAS)
            started.clear()
            finished.clear()
            with self.assertRaises(TimeoutError):
                await local.callable(WORKER).call("wait")
            await asyncio.wait_for(finished.wait(), 2)

    async def test_unregister_admitted_handler_replacement_disconnect_and_reconnect(self):
        started, release = asyncio.Event(), asyncio.Event()
        first, world = await self.plugin()
        old_handlers = handlers(1)
        async def held(context):
            started.set()
            await release.wait()
            return 1
        old_handlers["read"] = held
        registration = await self.schema.worker.register(world, old_handlers)
        await self.start(world)
        call = await self.world.callable(WORKER).start("read")
        await asyncio.wait_for(started.wait(), 2)
        await registration.unregister()
        with self.assertRaises(ValueError):
            await self.schema.worker.register(world, handlers(2))
        replacement, local = await self.plugin()
        second = await self.schema.worker.register(local, handlers(2))
        self.addAsyncCleanup(second.unregister)
        await local.ready()
        self.assertEqual(await self.schema.worker.Client(self.world).read(), 2)
        release.set()
        self.assertEqual(await call.wait(), 1)
        await replacement.close()
        second.active = False
        with self.assertRaises(RemoteError) as error:
            await self.schema.worker.Client(self.world).read()
        self.assertEqual(error.exception.code, "implementation_unavailable")
        fresh, local = await self.plugin()
        third = await self.schema.worker.register(local, handlers(3))
        self.addAsyncCleanup(third.unregister)
        with self.assertRaises(RemoteError) as error:
            await self.schema.worker.Client(self.world).read()
        self.assertEqual(error.exception.code, "plugin_not_ready")
        await local.ready()
        self.assertEqual(await self.schema.worker.Client(self.world).read(), 3)

    async def test_pause_stop_readiness_and_stale_contract_capability_denials(self):
        plugin, world = await self.plugin()
        registration = await self.schema.worker.register(world, handlers())
        self.addAsyncCleanup(registration.unregister)
        await self.start(world)
        await self.world.lifecycle(LifecycleAction.PAUSE)
        with self.assertRaises(RemoteError) as error:
            await self.schema.worker.Client(self.world).read()
        self.assertEqual(error.exception.code, "world_inactive")
        await self.world.lifecycle(LifecycleAction.START)
        with self.assertRaises(RemoteError) as error:
            await self.schema.worker.Client(self.world).read()
        self.assertEqual(error.exception.code, "plugin_not_ready")
        # Drain pause then start, reporting the fresh request explicitly.
        await plugin.next_notification()
        await plugin.next_notification()
        await world.ready()
        self.assertEqual(await self.schema.worker.Client(self.world).read(), 7)
        with self.assertRaises(ValueError):
            await self.world.callable("test:sdk@1.0.0/worker").call("input", (0,))
        with self.assertRaises(ValueError):
            stale.test_sdk_v1_0_0.worker.Client(self.world)
        async with await Client.connect(URL, TOKEN, [Capability.EXECUTE]) as wrong:
            local = wrong.world_with_schemas(1, stale.SCHEMAS)
            with self.assertRaises(RemoteError) as error:
                await local.register("test:sdk@1.0.0/worker", lambda *_: None)
            self.assertEqual(error.exception.code, "fingerprint_mismatch")
        async with await Client.connect(URL, TOKEN, [Capability.INVOKE]) as invoke_only:
            local = invoke_only.world_with_schemas(1, generated.SCHEMAS)
            with self.assertRaises(RemoteError) as error:
                await local.register(WORKER, lambda *_: None)
            self.assertEqual(error.exception.code, "forbidden")

    async def test_full_request_capacity_still_allows_cancellation_and_dropped_call_cleanup(self):
        started, finished = asyncio.Event(), asyncio.Event()
        plugin, world = await self.plugin()
        registration = await self.schema.worker.register(world, handlers(started=started, finish=finished))
        self.addAsyncCleanup(registration.unregister)
        await self.start(world)
        async with await Client.connect(URL, TOKEN, [Capability.INVOKE], config=Config(max_pending=1)) as caller:
            local = caller.world_with_schemas(1, generated.SCHEMAS)
            target = local.callable(WORKER)
            call = await target.start("wait")
            await asyncio.wait_for(started.wait(), 2)
            with self.assertRaises(BusyError):
                await target.start("read")
            self.assertTrue(await call.cancel())
            with self.assertRaises(RemoteError):
                await call.wait()
            await asyncio.wait_for(finished.wait(), 2)
            started.clear()
            finished.clear()
            call = await target.start("wait")
            await asyncio.wait_for(started.wait(), 2)
            del call
            gc.collect()
            await asyncio.wait_for(finished.wait(), 2)

    async def test_incoming_capacity_and_registration_limits_are_bounded(self):
        started, finished = asyncio.Event(), asyncio.Event()
        plugin, world = await self.plugin(config=Config(max_incoming=1, max_registrations=1))
        registration = await self.schema.worker.register(world, handlers(started=started, finish=finished))
        with self.assertRaises(BusyError):
            await self.schema.named.register(world, {"class": lambda *_: None})
        await self.start(world)
        call = await self.world.callable(WORKER).start("wait")
        await asyncio.wait_for(started.wait(), 2)
        with self.assertRaises(RemoteError):
            await self.world.callable(WORKER).call("read")
        with self.assertRaises(RemoteError):
            await call.wait()
        await asyncio.wait_for(finished.wait(), 2)
        self.assertTrue(plugin._closed)
        registration.active = False
        async with await Client.connect(URL, TOKEN, [Capability.READ]) as read_only:
            local = await read_only.world(1)
            with self.assertRaises(RemoteError) as error:
                await local.callable(WORKER).call("read")
            self.assertEqual(error.exception.code, "forbidden")

    async def test_pause_keeps_admitted_work_and_stop_is_sticky_across_restart(self):
        started, released, cancelled, finished = (asyncio.Event() for _ in range(4))
        functions = handlers()
        async def held(context):
            started.set()
            await released.wait()
            return 19
        async def stopping(context):
            started.set()
            await context.cancellation.cancelled()
            cancelled.set()
            await released.wait()
            finished.set()
            return 99
        functions["read"], functions["wait"] = held, stopping
        plugin, world = await self.plugin()
        registration = await self.schema.worker.register(world, functions)
        self.addAsyncCleanup(registration.unregister)
        await self.start(world)
        target = self.world.callable(WORKER)
        old = await target.start("read")
        await asyncio.wait_for(started.wait(), 2)
        await self.world.lifecycle(LifecycleAction.PAUSE)
        with self.assertRaises(RemoteError):
            await target.call("read")
        released.set()
        self.assertEqual(await old.wait(), 19)
        await self.world.lifecycle(LifecycleAction.START)
        await plugin.next_notification()
        await plugin.next_notification()
        await world.ready()
        started.clear()
        released.clear()
        old = await target.start("wait")
        await asyncio.wait_for(started.wait(), 2)
        await self.world.lifecycle(LifecycleAction.STOP)
        await asyncio.wait_for(cancelled.wait(), 2)
        await self.world.lifecycle(LifecycleAction.START)
        with self.assertRaises(RemoteError) as error:
            await old.wait()
        self.assertEqual(error.exception.code, "world_stopped")
        released.set()
        await asyncio.wait_for(finished.wait(), 2)


if __name__ == "__main__":
    unittest.main()
