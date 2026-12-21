"""Python subscriptions and event sources against the runtime runtime."""

import asyncio
import unittest

from framework_sdk import (Availability, Capability, Client, EntityFilter, LifecycleAction,
                           Named, PluginState, Presence, RemoteError, SubscriptionEnded, ValueError,
                           BrowseKind, BrowseRequest)
from test_generated import generated
from test_runtime import TOKEN, READ_TOKEN, URL

ROOT = 'test:python-world@1.0.0/'
PUBLISHER = ROOT + 'publisher'
EMITTER = ROOT + 'emitter'
EVENTS = ROOT + 'events'


@unittest.skipUnless(generated and URL, 'run tests/run_conformance.py for subscription acceptance')
class SubscriptionTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        loop = asyncio.get_running_loop()
        previous = loop.get_exception_handler()
        errors = []
        loop.set_exception_handler(lambda _, context: errors.append(context))
        async def verify():
            await asyncio.sleep(0)
            loop.set_exception_handler(previous)
            self.assertEqual(errors, [], 'background subscription task/future failed')
        self.addAsyncCleanup(verify)
        self.client = await Client.connect(URL, TOKEN, [Capability.READ, Capability.WRITE, Capability.LIFECYCLE])
        self.addAsyncCleanup(self.client.close)
        self.world = await self.client.world(1)
        await self.world.lifecycle(LifecycleAction.STOP)
        self.addAsyncCleanup(self.world.lifecycle, LifecycleAction.STOP)
        self.types = generated.test_python_world_v1_0_0

    async def plugin(self, world_id=1):
        client = await Client.connect(URL, TOKEN, [Capability.EXECUTE])
        self.addAsyncCleanup(client.close)
        world = client.world_with_schemas(world_id, generated.SCHEMAS)
        async def emit(context, value):
            await context.world.callable(context.concrete, context.entity).event('tick').publish(value)
            return value
        return client, world, {'emit': emit}

    async def start(self, world):
        await self.world.lifecycle(LifecycleAction.START)
        note = await asyncio.wait_for(world._client.next_notification(), 2)
        await world.report_lifecycle(note.lifecycle_status, PluginState.READY)

    async def test_typed_query_membership_projection_paths_and_snapshot_race(self):
        entity = await self.world.create_entity()
        target = await self.world.create_entity()
        self.addAsyncCleanup(self.world.delete_entity, entity)
        self.addAsyncCleanup(self.world.delete_entity, target)
        label = self.types.label.Value
        feed = await self.world.subscribe_query(filter=EntityFilter(entities=(entity,)), project=(label, label))
        async with feed:
            self.assertEqual(feed.snapshot.rows[0].components, (None, None))
            await label(text='first').set(self.world, entity)
            change = await asyncio.wait_for(feed.next(), 2)
            self.assertEqual(change.updated[0].components, (label(text='first'), label(text='first')))
            await label.remove(self.world, entity)
            self.assertEqual((await feed.next()).updated[0].components, (None, None))
        filter = EntityFilter(all=(Presence.component(label.TYPE_ID),), entities=(entity,))
        # Creation racing the initial snapshot is either in that snapshot or the next change.
        subscription, _ = await asyncio.gather(label.subscribe(self.world, filter=filter), label(text='raced').set(self.world, entity))
        async with subscription:
            rows = subscription.snapshot.rows
            if not rows:
                rows = (await asyncio.wait_for(subscription.next(), 2)).added
            self.assertEqual(rows[0].components, (label(text='raced'),))
            await label.remove(self.world, entity)
            self.assertEqual((await subscription.next()).removed, (entity,))
            await label(text='again').set(self.world, entity)
            self.assertEqual((await subscription.next()).added[0].entity, entity)
        from framework_sdk import RelationshipMatch, RelationshipStep
        path = (RelationshipMatch((RelationshipStep(ROOT + 'parent'),), EntityFilter(entities=(target,))),)
        async with await self.world.subscribe_query(filter=EntityFilter(entities=(entity,)), related=path) as feed:
            self.assertEqual(feed.snapshot.rows, ())
            await self.world.add_relationship(entity, ROOT + 'parent', target)
            self.assertEqual((await feed.next()).added[0].entity, entity)
            await self.world.remove_relationship(entity, ROOT + 'parent', target)
            self.assertEqual((await feed.next()).removed, (entity,))

    async def test_browse_metadata_pages_and_selected_entity_observation(self):
        entities = [await self.world.create_entity() for _ in range(140)]
        for entity in entities:
            self.addAsyncCleanup(self.world.delete_entity, entity)
        first = await self.world.browse(BrowseRequest(BrowseKind.ENTITY))
        self.assertEqual(len(first.rows), 100)
        second = await self.world.browse(BrowseRequest(BrowseKind.ENTITY, after=first.next))
        self.assertGreater(second.rows[0].key, first.rows[-1].key)
        selected = entities[-1]
        matches = await self.world.browse(BrowseRequest(BrowseKind.ENTITY, search=str(selected.id)))
        self.assertIn(selected.id, [row.key.id for row in matches.rows])
        request = BrowseRequest(BrowseKind.COMPONENT, entity=selected)
        async with await self.world.subscribe_browse(request) as feed:
            self.assertEqual(feed.snapshot.rows, ())
            await self.types.label.Value(text='metadata only').set(self.world, selected)
            update = await asyncio.wait_for(feed.next(), 5)
            self.assertEqual(update.snapshot.rows[0].key.type_id, self.types.label.Value.TYPE_ID)
            self.assertEqual(feed.snapshot, update.snapshot)
        with self.assertRaises(ValueError):
            await (await self.client.world(2)).browse(request)

    async def test_instance_availability_is_separate_from_persistent_query_membership(self):
        entity = await self.world.create_entity()
        self.addAsyncCleanup(self.world.delete_entity, entity)
        await self.world.attach_behaviour(entity, EMITTER)
        async with await self.world.subscribe_instances() as instances:
            async with await self.world.subscribe_query(filter=EntityFilter(
                    entities=(entity,), all=(Presence.behaviour(EMITTER),))) as query:
                self.assertEqual(query.snapshot.rows[0].entity, entity)
                plugin, world, handlers = await self.plugin()
                registration = await self.types.emitter.register(world, handlers)
                change = await instances.next()
                self.assertEqual(next(b.availability for b in change.snapshot.behaviours if b.address.entity == entity), Availability.AVAILABLE)
                await plugin.close()
                change = await instances.next()
                self.assertEqual(next(b.availability for b in change.snapshot.behaviours if b.address.entity == entity), Availability.UNAVAILABLE)
                self.assertEqual(query._queue.qsize(), 0)
                self.assertEqual((await self.world.query(filter=EntityFilter(entities=(entity,)))).rows[0].entity, entity)
                registration.active = False

    async def test_generated_nominal_events_diamond_views_lifecycle_and_rebinding(self):
        await self.world.declare_service(PUBLISHER)
        plugin, world, handlers = await self.plugin()
        registration = await self.types.publisher.register(world, handlers)
        source = self.types.events.Changed.source(self.world, PUBLISHER)
        dynamic = world.callable(PUBLISHER).event('changed', contract=ROOT + 'left')
        entity = await self.world.create_entity()
        self.addAsyncCleanup(self.world.delete_entity, entity)
        payload = self.types.reading.Reading(value=7, entity=world.entity(entity.id))
        typed_source = self.types.events.Changed.source(world, PUBLISHER)
        async with await source.subscribe() as feed:
            with self.assertRaises(RemoteError):
                await typed_source.publish(payload)  # Inactive.
            await self.start(world)
            await typed_source.publish(payload)
            event = await feed.next()
            self.assertEqual((event.sequence, event.payload), (1, self.types.reading.Reading(value=7, entity=entity)))
            await dynamic.publish(Named(ROOT + 'reading', {'value': 8, 'entity': world.entity(entity.id)}))
            self.assertEqual((await feed.next()).payload.value, 8)
            await self.world.lifecycle(LifecycleAction.PAUSE)
            with self.assertRaises(RemoteError):
                await typed_source.publish(payload)
            await registration.unregister()
            with self.assertRaises(RemoteError):
                await typed_source.publish(payload)
            await plugin.close()
            other, replacement, handlers = await self.plugin()
            registration = await self.types.publisher.register(replacement, handlers)
            self.addAsyncCleanup(registration.unregister)
            await self.world.lifecycle(LifecycleAction.START)
            request = await asyncio.wait_for(other.next_notification(), 2)
            # Registration reply may include the paused status; START is its new notification.
            while request.lifecycle_status.state.value != 1:
                request = await asyncio.wait_for(other.next_notification(), 2)
            await replacement.report_lifecycle(request.lifecycle_status, PluginState.READY)
            replacement_source = self.types.events.Changed.source(replacement, PUBLISHER)
            await replacement_source.publish(self.types.reading.Reading(value=9, entity=replacement.entity(entity.id)))
            self.assertEqual((await feed.next()).sequence, 3)
        with self.assertRaises(ValueError):
            self.world.callable(PUBLISHER).event('changed', contract=ROOT + 'unrelated')
        with self.assertRaises(ValueError):
            self.world.callable(PUBLISHER).event('emit')
        with self.assertRaises(ValueError):
            await replacement_source.publish(payload)  # Foreign connection entity.

    async def test_event_behaviour_sources_read_only_denials_and_fresh_reconnect(self):
        entity = await self.world.create_entity()
        self.addAsyncCleanup(self.world.delete_entity, entity)
        await self.world.attach_behaviour(entity, EMITTER)
        plugin, world, handlers = await self.plugin()
        registration = await self.types.emitter.register(world, handlers)
        self.addAsyncCleanup(registration.unregister)
        reader = await Client.connect(URL, READ_TOKEN, [Capability.READ])
        self.addAsyncCleanup(reader.close)
        read_world = await reader.world(1)
        source = read_world.callable(EMITTER, read_world.entity(entity.id)).event('tick')
        feed = await source.subscribe()
        await self.start(world)
        publisher = world.callable(EMITTER, world.entity(entity.id)).event('tick')
        with self.assertRaises(RemoteError):
            await source.publish(5)
        with self.assertRaises(RemoteError):
            await self.world.callable(EMITTER, entity).event('tick').publish(5)
        await publisher.publish(5)
        self.assertEqual((await feed.next()).payload, 5)
        await reader.close()
        with self.assertRaises(SubscriptionEnded):
            await feed.next()
        fresh = await Client.connect(URL, READ_TOKEN, [Capability.READ])
        self.addAsyncCleanup(fresh.close)
        fresh_world = await fresh.world(1)
        fresh_source = fresh_world.callable(EMITTER, fresh_world.entity(entity.id)).event('tick')
        async with await fresh_source.subscribe() as new_feed:
            self.assertEqual(new_feed.sequence, 0)
            await publisher.publish(6)
            self.assertEqual((await new_feed.next()).sequence, 1)

    async def test_bidirectional_fixture_plugin_event_interoperability(self):
        caller = await Client.connect(URL, TOKEN, [Capability.READ, Capability.INVOKE])
        self.addAsyncCleanup(caller.close)
        world = await caller.world(2)
        async with await world.callable(PUBLISHER).event('tick').subscribe() as feed:
            result = await self.types.publisher.Client(world).emit(value=12345)
            self.assertEqual(result, 12345)
            self.assertEqual((await feed.next()).payload, 12345)
        plugin, publisher, handlers = await self.plugin(world_id=2)
        registration = await self.types.python_publisher.register(publisher, handlers)
        self.addAsyncCleanup(registration.unregister)
        await publisher.ready()  # Registration acknowledges the running generation.
        await self.types.events.Tick.source(publisher, ROOT + 'python-publisher').publish(987654321)
    async def test_subscriptions_require_read_and_absent_event_sources_fail(self):
        client = await Client.connect(URL, TOKEN, [Capability.WRITE])
        self.addAsyncCleanup(client.close)
        world = client.world_with_schemas(1, generated.SCHEMAS)
        for operation in (world.subscribe_query, world.subscribe_instances,
                          world.callable(PUBLISHER).event('tick').subscribe):
            with self.assertRaises(RemoteError) as error:
                await operation()
            self.assertEqual(error.exception.code, 'forbidden')
        self.assertFalse(client._subscriptions.entries)
        entity = await self.world.create_entity()
        self.addAsyncCleanup(self.world.delete_entity, entity)
        with self.assertRaises(RemoteError):
            await self.world.callable(EMITTER, entity).event('tick').subscribe()
