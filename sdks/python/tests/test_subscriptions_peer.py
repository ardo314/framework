"""Deterministic peer coverage for subscription races, bounds and protocol fences."""

import asyncio

from framework_sdk import BusyError, Config, ProtocolError, RemoteError, SubscriptionEnded
from framework_sdk import _cbor as cbor
from test_peer import PeerFixture, reply
from test_world_peer import contracts, COUNTER
from test_values import schemas


def notification(operation, body, world=1):
    return cbor.encode([1, 3, 0, [world], operation, cbor.encode(body)])


def event_contracts():
    return schemas([{"id": "t:p@1.0.0/service", "name": "service", "kind": "service", "implements": [],
                     "members": [{"name": "tick", "kind": "event",
                                  "payload": {"kind": "primitive", "value": "u64"}}]}])


class SubscriptionPeerTests(PeerFixture):
    async def asyncSetUp(self):
        loop = asyncio.get_running_loop()
        previous = loop.get_exception_handler()
        errors = []
        loop.set_exception_handler(lambda _, context: errors.append(context))
        async def verify():
            await asyncio.sleep(0)
            loop.set_exception_handler(previous)
            self.assertEqual(errors, [], "background subscription task/future failed")
        self.addAsyncCleanup(verify)

    async def test_immediate_changes_after_snapshot_and_cancellation_fence(self):
        async def handler(socket):
            request = cbor.decode(await socket.recv())
            identity = request[2]
            columns = cbor.decode(request[5])[1]
            await socket.send(reply(request, [identity, 0, [columns, []]]))
            await socket.send(notification(102, [identity, 1, [[1, [[b'\x81\x07']]]], [], []]))
            cancel = cbor.decode(await socket.recv())
            self.assertEqual((cancel[4], cbor.decode(cancel[5])), (25, [identity]))
            await socket.send(notification(102, [identity, 2, [], [1], []]))
            await socket.send(reply(cancel, True))
            ping = cbor.decode(await socket.recv())
            await socket.send(reply(ping, []))
            await socket.wait_closed()
        client = await self.client(handler)
        world = client.world_with_schemas(1, contracts())
        feed = await world.subscribe_query(project=(COUNTER,))
        self.assertEqual(feed.snapshot.rows, ())
        change = await feed.next()
        self.assertEqual((change.sequence, change.added[0].components), (1, ({'value': 7},)))
        self.assertTrue(await feed.unsubscribe())
        await client._request(None, 1, [])
        self.assertFalse(client._subscriptions.entries)
        with self.assertRaises(SubscriptionEnded):
            await feed.next()

    async def test_local_overflow_ends_only_feed_and_uses_reserved_control_slot(self):
        for event in (False, True):
            with self.subTest(event=event):
                sent = asyncio.Event()
                async def handler(socket):
                    request = cbor.decode(await socket.recv())
                    identity = request[2]
                    snapshot = [] if event else [[], []]
                    await socket.send(reply(request, [identity, 0, snapshot]))
                    ping = cbor.decode(await socket.recv())
                    for seq in (1, 2):
                        body = [identity, seq, b'\x07'] if event else [identity, seq, [[seq, []]], [], []]
                        await socket.send(notification(105 if event else 102, body))
                    cancel = cbor.decode(await socket.recv())
                    self.assertEqual(cancel[4], 25)
                    await socket.send(reply(cancel, True))
                    await socket.send(reply(ping, []))
                    sent.set()
                    await socket.wait_closed()
                client = await self.client(handler, Config(max_pending=1, subscription_capacity=1))
                world = client.world_with_schemas(1, event_contracts() if event else contracts())
                feed = (await world.callable('t:p@1.0.0/service').event('tick').subscribe() if event
                        else await world.subscribe_query())
                await client._request(None, 1, [])
                await sent.wait()
                with self.assertRaises(SubscriptionEnded) as error:
                    await feed.next()
                self.assertEqual((error.exception.code, error.exception.cause),
                                 ('event_gap' if event else 'resync_required', 'local_slow_consumer'))
                self.assertFalse(client._closed)
                self.assertFalse(client._subscriptions.entries)
                await client.close()

    async def test_terminal_gap_discards_queued_changes_and_wakes_all_waiters(self):
        for event in (False, True):
            with self.subTest(event=event):
                async def handler(socket):
                    request = cbor.decode(await socket.recv())
                    await socket.send(reply(request, [request[2], 0, [] if event else [[], []]]))
                    ping = cbor.decode(await socket.recv())
                    await socket.send(notification(104, [request[2], 5, 'event_gap' if event else 'resync_required', 'slow_consumer']))
                    await socket.send(reply(ping, []))
                    await socket.wait_closed()
                client = await self.client(handler)
                world = client.world_with_schemas(1, event_contracts() if event else contracts())
                feed = (await world.callable('t:p@1.0.0/service').event('tick').subscribe() if event
                        else await world.subscribe_query())
                waits = [asyncio.create_task(feed.next()) for _ in range(2)]
                await client._request(None, 1, [])
                for wait in waits:
                    with self.assertRaises(SubscriptionEnded):
                        await asyncio.wait_for(wait, 2)
                self.assertFalse(client._subscriptions.entries)
                await client.close()

    async def test_sequence_gap_is_explicit_and_cancelled(self):
        async def handler(socket):
            request = cbor.decode(await socket.recv())
            await socket.send(reply(request, [request[2], 0, [[], []]]))
            await socket.send(notification(102, [request[2], 2, [], [], []]))
            cancel = cbor.decode(await socket.recv())
            await socket.send(reply(cancel, True))
            await socket.wait_closed()
        client = await self.client(handler)
        feed = await client.world_with_schemas(1, contracts()).subscribe_query()
        with self.assertRaises(SubscriptionEnded) as error:
            await feed.next()
        self.assertEqual(error.exception.cause, 'sequence_gap')
        await feed.unsubscribe()

    async def test_malformed_snapshot_or_notification_closes_pending_work(self):
        for fault in ('id', 'sequence', 'columns', 'before-reply', 'wrong-kind', 'foreign-id', 'rows', 'overlap', 'terminal', 'after-cancel'):
            with self.subTest(fault=fault):
                async def handler(socket):
                    request = cbor.decode(await socket.recv())
                    identity = request[2]
                    if fault == 'before-reply':
                        await socket.send(notification(102, [identity, 1, [], [], []]))
                    else:
                        snapshot = [identity + (fault == 'id'), int(fault == 'sequence'),
                                    [[['invalid', 'bad']] if fault == 'columns' else [], []]]
                        await socket.send(reply(request, snapshot))
                        if fault not in ('id', 'sequence', 'columns'):
                            ping = cbor.decode(await socket.recv())
                            body = [identity, 1, [[1, []]], [], []]
                            operation = 102
                            if fault == 'wrong-kind':
                                operation, body = 103, [identity, 1, [[], [], [], []]]
                            elif fault == 'foreign-id':
                                body[0] += 1
                            elif fault == 'rows':
                                body[2] = [[0, []]]
                            elif fault == 'overlap':
                                body[3] = [1]
                            elif fault == 'terminal':
                                operation, body = 104, [identity, 1, 'event_gap', 'slow_consumer']
                            elif fault == 'after-cancel':
                                self.assertEqual(ping[4], 25)
                                await socket.send(reply(ping, True))
                                ping = cbor.decode(await socket.recv())
                            await socket.send(notification(operation, body))
                    await socket.wait_closed()
                client = await self.client(handler)
                world = client.world_with_schemas(1, contracts())
                if fault in ('id', 'sequence', 'columns', 'before-reply'):
                    with self.assertRaises(ProtocolError):
                        await world.subscribe_query()
                else:
                    feed = await world.subscribe_query()
                    if fault == 'after-cancel':
                        await feed.unsubscribe()
                    with self.assertRaises(ProtocolError):
                        await client._request(None, 1, [])
                await client.close()

    async def test_cancelled_subscription_creation_closes_uncertain_session(self):
        seen = asyncio.Event()
        async def handler(socket):
            await socket.recv()
            seen.set()
            await socket.wait_closed()
        client = await self.client(handler)
        task = asyncio.create_task(client.world_with_schemas(1, contracts()).subscribe_query())
        await seen.wait()
        task.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await task
        self.assertTrue(client._closed)
        self.assertFalse(client._subscriptions.entries)

    async def test_initial_rejection_releases_admission_and_keeps_connection(self):
        async def handler(socket):
            request = cbor.decode(await socket.recv())
            await socket.send(reply(request, ['subscription_limit', 'full'], kind=2))
            request = cbor.decode(await socket.recv())
            await socket.send(reply(request, [request[2], 0, [[], []]]))
            await socket.wait_closed()
        client = await self.client(handler, Config(max_subscriptions=1))
        world = client.world_with_schemas(1, contracts())
        with self.assertRaises(RemoteError):
            await world.subscribe_query()
        feed = await world.subscribe_query()
        with self.assertRaises(BusyError):
            await world.subscribe_instances()
        await client.close()
        with self.assertRaises(SubscriptionEnded) as error:
            await feed.next()
        self.assertEqual(error.exception.cause, 'transport_disconnected')
    async def test_creation_timeout_and_cancelled_unsubscribe_close_uncertain_session(self):
        for creating in (True, False):
            with self.subTest(creating=creating):
                seen = asyncio.Event()
                async def handler(socket):
                    request = cbor.decode(await socket.recv())
                    if not creating:
                        await socket.send(reply(request, [request[2], 0, [[], []]]))
                        await socket.recv()
                    seen.set()
                    await socket.wait_closed()
                client = await self.client(handler, Config(request_timeout=0.1 if creating else 10))
                world = client.world_with_schemas(1, contracts())
                if creating:
                    with self.assertRaises(TimeoutError):
                        await world.subscribe_query()
                else:
                    feed = await world.subscribe_query()
                    task = asyncio.create_task(feed.unsubscribe())
                    await seen.wait()
                    task.cancel()
                    with self.assertRaises(asyncio.CancelledError):
                        await task
                self.assertTrue(client._closed)
                self.assertFalse(client._subscriptions.entries)

    async def test_bad_event_payload_and_instance_snapshot_are_not_exposed(self):
        for event in (True, False):
            with self.subTest(event=event):
                async def handler(socket):
                    request = cbor.decode(await socket.recv())
                    await socket.send(reply(request, [request[2], 0, [] if event else [[], [], [], []]]))
                    await socket.recv()
                    payload = b'\xf5' if event else [[], [['unknown', 9]], [], []]
                    await socket.send(notification(105 if event else 103, [request[2], 1, payload]))
                    await socket.wait_closed()
                client = await self.client(handler)
                world = client.world_with_schemas(1, event_contracts() if event else contracts())
                feed = (await world.callable('t:p@1.0.0/service').event('tick').subscribe() if event
                        else await world.subscribe_instances())
                wait = asyncio.create_task(feed.next())
                with self.assertRaises(ProtocolError):
                    await client._request(None, 1, [])
                with self.assertRaises(SubscriptionEnded):
                    await wait
                await client.close()

    async def test_independent_event_feeds_keep_duplicate_payloads_and_own_sequences(self):
        async def handler(socket):
            ids = []
            for _ in range(2):
                request = cbor.decode(await socket.recv())
                ids.append(request[2])
                await socket.send(reply(request, [request[2], 0, []]))
            ping = cbor.decode(await socket.recv())
            for seq in (1, 2):
                for identity in ids:
                    await socket.send(notification(105, [identity, seq, b'\x07']))
            await socket.send(reply(ping, []))
            await socket.wait_closed()
        client = await self.client(handler)
        world = client.world_with_schemas(1, event_contracts())
        source = world.callable('t:p@1.0.0/service').event('tick')
        first, second = await source.subscribe(), await source.subscribe()
        await client._request(None, 1, [])
        for feed in (first, second):
            self.assertEqual([(await feed.next()).sequence for _ in range(2)], [1, 2])
        await client.close()
