import asyncio
import gc

from framework_sdk import Capability, ProtocolError, ValueError
from framework_sdk import _cbor as cbor
from test_peer import PeerFixture, reply
from test_values import schemas

WORKER = "t:p@1.0.0/worker"


def contracts():
    return schemas([{"id": WORKER, "name": "worker", "kind": "service", "implements": [],
                     "members": [{"name": "read", "kind": "function", "parameters": [],
                                  "result": {"kind": "primitive", "value": "u64"}}]}])


class ExecutionPeerTests(PeerFixture):
    async def test_dispatch_identity_contract_and_cancel_context_are_validated(self):
        for fault in ("zero", "world", "fingerprint", "entity", "owner", "deadline", "future-cancel"):
            with self.subTest(fault=fault):
                registry = contracts()
                async def peer(socket):
                    register = cbor.decode(await socket.recv())
                    self.assertEqual(register[4], 34)
                    await socket.send(reply(register, [0, 0]))
                    await socket.recv()  # A separate pending request must fail on teardown.
                    body = [1, [], WORKER, registry.fingerprint(WORKER), "read", b"\x80", 30000]
                    world, dispatch_id = [1], 1
                    if fault == "zero":
                        dispatch_id = 0
                    elif fault == "world":
                        world = [2]
                    elif fault == "fingerprint":
                        body[3] = "wrong"
                    elif fault == "entity":
                        body[1] = [1]
                    elif fault == "owner":
                        body[2] = "t:p@1.0.0/other"
                    elif fault == "deadline":
                        body[6] = 0
                    if fault == "future-cancel":
                        frame = [1, 3, 0, [1], 101, cbor.encode([99, "cancelled"])]
                    else:
                        frame = [1, 0, dispatch_id, world, 22, cbor.encode(body)]
                    await socket.send(cbor.encode(frame))
                    await socket.wait_closed()
                called = []
                async def implementation(*args):
                    called.append(args)
                    return 7
                client = await self.client(peer, capabilities=(Capability.EXECUTE,))
                world = client.world_with_schemas(1, registry)
                registration = await world.register(WORKER, implementation)
                with self.assertRaises(ProtocolError):
                    await client._request(None, 1, [])
                self.assertEqual(called, [])
                registration.active = False
                await client.close()

    async def test_cancelling_pending_registration_closes_ambiguous_ownership(self):
        seen, closed = asyncio.Event(), asyncio.Event()
        async def peer(socket):
            request = cbor.decode(await socket.recv())
            self.assertEqual(request[4], 34)
            seen.set()
            await socket.wait_closed()
            closed.set()
        client = await self.client(peer, capabilities=(Capability.EXECUTE,))
        world = client.world_with_schemas(1, contracts())
        async def implementation(*_):
            return 7
        task = asyncio.create_task(world.register(WORKER, implementation))
        await seen.wait()
        task.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await task
        await asyncio.wait_for(closed.wait(), 2)
        self.assertTrue(client._closed)

    async def test_dropped_registration_unregisters_with_immutable_retired_handler(self):
        unregistered = asyncio.Event()
        async def peer(socket):
            request = cbor.decode(await socket.recv())
            await socket.send(reply(request, [0, 0]))
            request = cbor.decode(await socket.recv())
            self.assertEqual(request[4], 15)
            self.assertEqual(cbor.decode(request[5]), [WORKER])
            await socket.send(reply(request, [0, 0]))
            unregistered.set()
            await socket.wait_closed()
        client = await self.client(peer, capabilities=(Capability.EXECUTE,))
        world = client.world_with_schemas(1, contracts())
        async def implementation(*_):
            return 7
        token = await world.register(WORKER, implementation)
        del token
        gc.collect()
        await asyncio.wait_for(unregistered.wait(), 2)
        self.assertIn((1, WORKER), client._execution.entries)

    async def test_inline_result_is_validated_and_not_mistaken_for_a_framework_error(self):
        async def peer(socket):
            request = cbor.decode(await socket.recv())
            self.assertEqual(request[4], 20)
            await socket.send(reply(request, [b"\xf5"]))  # bool is not u64
            await socket.wait_closed()
        client = await self.client(peer, capabilities=(Capability.INVOKE,))
        world = client.world_with_schemas(1, contracts())
        with self.assertRaises(ValueError):
            await world.callable(WORKER).call("read")
