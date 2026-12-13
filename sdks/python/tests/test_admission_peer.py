"""Controlled control/ordinary admission overlap, including HTTP-backed calls."""

import asyncio

import httpx

from framework_sdk import BusyError, Capability, ClosedError, Config, RemoteError
from framework_sdk import _cbor as cbor
from test_peer import PeerFixture, reply
from test_subscriptions_peer import notification
from test_values import schemas

TYPE = "t:p@1.0.0/worker"
U64 = {"kind": "primitive", "value": "u64"}


class AdmissionPeerTests(PeerFixture):
    async def test_cancelled_control_retains_only_its_reserved_slot_until_reply_or_teardown(self):
        first_seen, both_seen, release, last_seen = (asyncio.Event() for _ in range(4))

        async def peer(socket):
            ordinary = cbor.decode(await socket.recv())
            self.assertEqual(ordinary[4], 1)
            first_seen.set()
            control = cbor.decode(await socket.recv())
            self.assertEqual(control[4], 21)
            both_seen.set()
            await release.wait()
            await socket.send(reply(control, True))
            await socket.send(reply(ordinary, []))
            failed = cbor.decode(await socket.recv())
            await socket.send(reply(failed, ["unavailable", "test failure"], kind=2))
            final = cbor.decode(await socket.recv())
            self.assertEqual(final[4], 21)
            last_seen.set()
            await socket.wait_closed()

        client = await self.client(peer, Config(max_pending=1))
        tasks = []
        async def cleanup():
            await client.close()
            await asyncio.gather(*tasks, return_exceptions=True)
        self.addAsyncCleanup(cleanup)
        ordinary = asyncio.create_task(client._request(None, 1, []))
        tasks.append(ordinary)
        await asyncio.wait_for(first_seen.wait(), 5)
        control = asyncio.create_task(client._request(1, 21, [7], control=True))
        tasks.append(control)
        await asyncio.wait_for(both_seen.wait(), 5)
        control.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await control
        next_id = client._next_id
        for is_control in (False, True):
            with self.assertRaises(BusyError):
                await client._request(1, 21 if is_control else 1, [], control=is_control)
        self.assertEqual(client._next_id, next_id, "Rejected work must not allocate or send request IDs")
        release.set()
        self.assertEqual(await ordinary, [])
        self.assertEqual(client._control_pending, set())
        with self.assertRaises(RemoteError):
            await client._request(1, 21, [7], control=True)
        self.assertEqual(client._control_pending, set(), "Framework errors release reserved admission")
        final = asyncio.create_task(client._request(1, 21, [7], control=True))
        tasks.append(final)
        await asyncio.wait_for(last_seen.wait(), 5)
        await client.close()
        with self.assertRaises(ClosedError):
            await final
        self.assertEqual(client._pending, {})
        self.assertEqual(client._control_pending, set())

    async def test_completed_stream_control_does_not_consume_next_http_call_slot(self):
        registry = schemas([{"id": TYPE, "name": "worker", "kind": "service", "implements": [],
            "members": [{"name": "output", "kind": "function", "parameters": [],
                         "result": {"kind": "stream", "value": U64}},
                        {"name": "large", "kind": "function", "parameters": [{"name": "data",
                         "value": {"kind": "list", "value": {"kind": "primitive", "value": "u8"}}}],
                         "result": U64}]}])
        held, admitted, release = asyncio.Event(), asyncio.Event(), asyncio.Event()
        uploads, wire = [], []

        async def peer(socket):
            request = cbor.decode(await socket.recv())
            await socket.send(notification(106, [request[2], 7, 0]))
            await socket.send(reply(request, [b"\x01"]))
            await socket.send(notification(107, [[7, 1, 1], 0, 64, 1]))
            credit = cbor.decode(await socket.recv())
            self.assertEqual(credit[4], 28)
            await socket.send(reply(credit, []))
            await socket.send(notification(110, [[7, 1, 1], 1, []]))
            finish = cbor.decode(await socket.recv())
            self.assertEqual((finish[4], cbor.decode(finish[5])), (31, [[7, 1, 1]]))
            # The authoritative scope terminal precedes its finish request reply.
            # Hold that reply until the next large call has been admitted.
            await socket.send(notification(111, [7, 0, "completed"]))
            held.set()
            following = cbor.decode(await socket.recv())
            wire.extend([finish[4], following[4]])
            self.assertEqual(following[4], 20 | 0x8000)
            self.assertEqual(following[2], finish[2] + 1)
            self.assertEqual(cbor.decode(following[5])[1], len(uploads[0]))
            admitted.set()
            await release.wait()
            await socket.send(reply(following, [cbor.encode(42)], operation=20))
            await socket.send(reply(finish, []))
            await socket.wait_closed()

        client = await self.client(peer, Config(max_pending=1, stream_pending=1),
                                   capabilities=(Capability.INVOKE,), http=True)
        async def http(request):
            if request.method == "DELETE":
                return httpx.Response(204)  # Withdraw a staged upload after failed admission.
            self.assertEqual(request.method, "PUT")
            uploads.append(await request.aread())
            return httpx.Response(201)
        client._http._transport = httpx.AsyncClient(transport=httpx.MockTransport(http))
        target = client.world_with_schemas(1, registry).callable(TYPE)
        async with await target.start("output") as first:
            scope = await first.streams()
            receiver = await scope.receiver(await first.wait())
            self.assertEqual([item async for item in receiver], [])
            await asyncio.wait_for(held.wait(), 5)
            self.assertEqual(await scope.ended(), "completed")
        self.assertEqual([op for _, op, _ in client._pending.values()], [31])
        try:
            following = await target.start("large", (b"a" * 600000,))
        except BusyError:
            self.fail(f"Completed stream left the next ordinary call blocked: "
                      f"pending operations={[op for _, op, _ in client._pending.values()]}, "
                      f"scopes={len(client._streams.scopes)}, "
                      f"stream requests={len(client._stream_pending)}")
        await asyncio.wait_for(admitted.wait(), 5)
        with self.assertRaises(BusyError):
            await client._request(None, 1, [])
        with self.assertRaises(BusyError):
            await client._request(1, 21, [first.id], control=True)
        release.set()
        self.assertEqual(await following.wait(), 42)
        await client._execution.worker  # Also fence the deliberately delayed control reply.
        self.assertEqual(wire, [31, 20 | 0x8000])
        self.assertEqual(cbor.decode(uploads[0])[4], "large")
        self.assertEqual(client._pending, {})
        self.assertFalse(client._closed, client.failure)
