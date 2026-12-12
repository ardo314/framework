"""Independent resource admission/teardown checks complement the combined workflow."""

import asyncio
import unittest

from framework_sdk import Capability, Config, ProtocolError, ValueError
from framework_sdk import _cbor as cbor
from test_peer import PeerFixture
from test_streams_peer import contracts, TYPE
from test_subscriptions_peer import notification


class ConfigTests(unittest.TestCase):
    def test_invalid_bounds_fail_before_network_admission(self):
        for options in (dict(max_pending=0), dict(max_incoming=True), dict(max_subscriptions=0),
                        dict(subscription_capacity=-1), dict(max_streams=0), dict(max_stream_scopes=0),
                        dict(stream_pending=0), dict(stream_window=257), dict(streams_per_call=0),
                        dict(http_transfers=1), dict(max_transfers=0), dict(max_transfers=257),
                        dict(max_bulk_bytes=1023), dict(max_bulk_bytes=2**31 + 1), dict(max_blob_bytes=-1)):
            with self.subTest(options=options), self.assertRaises(ValueError):
                Config(**options)


class LimitPeerTests(PeerFixture):
    async def test_stream_scope_capacity_closes_and_wakes_every_waiter(self):
        async def peer(socket):
            first = cbor.decode(await socket.recv())
            second = cbor.decode(await socket.recv())
            await socket.send(notification(106, [first[2], 7, 0]))
            await socket.send(notification(106, [second[2], 8, 0]))
            await socket.wait_closed()
        client = await self.client(peer, Config(max_stream_scopes=1), capabilities=(Capability.INVOKE,))
        world = client.world_with_schemas(1, contracts())
        target = world.callable(TYPE)
        first = await target.start("output")
        second = await target.start("output")
        outcomes = await asyncio.gather(first.wait(), second.wait(), return_exceptions=True)
        self.assertTrue(all(isinstance(e, ProtocolError) for e in outcomes), outcomes)
        self.assertEqual(client._streams.scopes, {})
        self.assertEqual(client._streams.pending, {})
        self.assertEqual(client._pending, {})
