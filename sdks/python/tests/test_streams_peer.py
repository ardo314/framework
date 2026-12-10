"""Deterministic stream protocol, admission, credit and interruption tests."""

import asyncio

from framework_sdk import Capability, Config, ProtocolError, RemoteError, StreamError, ValueError
from framework_sdk import _cbor as cbor
from test_peer import PeerFixture, reply
from test_values import schemas
from test_subscriptions_peer import notification

TYPE = 't:p@1.0.0/worker'
U64 = {'kind': 'primitive', 'value': 'u64'}
STREAM = {'kind': 'stream', 'value': U64}


def contracts():
    return schemas([{'id': TYPE, 'name': 'worker', 'kind': 'service', 'implements': [],
                     'members': [{'name': 'sum', 'kind': 'function', 'parameters': [{'name': 'input', 'value': STREAM}], 'result': U64},
                                 {'name': 'output', 'kind': 'function', 'parameters': [], 'result': STREAM}]}])


class StreamPeerTests(PeerFixture):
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

    async def test_malformed_scope_open_and_credit_close_pending_call(self):
        for fault in ('scope-zero', 'role', 'request', 'world', 'callee', 'duplicate-scope',
                      'open-zero', 'open-bytes', 'open-window', 'duplicate-open', 'capacity',
                      'credit-overflow', 'credit-backwards', 'credit-role'):
            with self.subTest(fault=fault):
                async def handler(socket):
                    request = cbor.decode(await socket.recv())
                    scope = [request[2], 7, 0]
                    if fault == 'scope-zero':
                        scope[1] = 0
                    elif fault == 'role':
                        scope[2] = 2
                    elif fault == 'request':
                        scope[0] += 1
                    elif fault == 'callee':
                        scope = [0, 7, 1]
                    await socket.send(notification(106, scope, world=2 if fault == 'world' else 1))
                    if fault == 'duplicate-scope':
                        await socket.send(notification(106, scope))
                    elif fault.startswith('open') or fault in ('duplicate-open', 'capacity') or fault.startswith('credit'):
                        opened = [[7, 0, 1], 0, 64, 1]
                        if fault == 'open-zero':
                            opened[0][2] = 0
                        elif fault == 'open-bytes':
                            opened[2] = 1024 * 1024
                        elif fault == 'open-window':
                            opened[3] = 0
                        await socket.send(notification(107, opened))
                        if fault == 'duplicate-open':
                            await socket.send(notification(107, opened))
                        elif fault == 'capacity':
                            opened[0][2] = 2
                            await socket.send(notification(107, opened))
                        elif fault.startswith('credit'):
                            key = [7, 1 if fault == 'credit-role' else 0, 1]
                            await socket.send(notification(108, [key, 2 if fault == 'credit-overflow' else 1]))
                            if fault == 'credit-backwards':
                                await socket.send(notification(108, [key, 0]))
                    await socket.wait_closed()
                client = await self.client(handler, Config(max_streams=1), capabilities=(Capability.INVOKE,))
                world = client.world_with_schemas(1, contracts())
                call = await world.callable(TYPE).start('sum', (1,))
                with self.assertRaises(ProtocolError):
                    await call.wait()
                await client.close()

    async def test_bad_data_credit_eof_and_terminal_are_not_exposed(self):
        for fault in ('sequence', 'credit', 'bytes', 'eof-order', 'failure', 'terminal-world', 'unknown-key', 'payload'):
            with self.subTest(fault=fault):
                cancelled = asyncio.Event()
                async def handler(socket):
                    request = cbor.decode(await socket.recv())
                    await socket.send(notification(106, [request[2], 7, 0]))
                    await socket.send(reply(request, [b'\x01']))
                    await socket.send(notification(107, [[7, 1, 1], 0, 8, 1]))
                    credit = cbor.decode(await socket.recv())
                    self.assertEqual(credit[4], 28)
                    await socket.send(reply(credit, []))
                    ping = cbor.decode(await socket.recv())
                    body = [[7, 1, 1], 1, b'\x07']
                    operation = 109
                    if fault == 'sequence':
                        body[1] = 2
                    elif fault == 'bytes':
                        body[2] = bytes(9)
                    elif fault == 'unknown-key':
                        body[0][2] = 2
                    elif fault == 'payload':
                        body[2] = b'\xf5'
                    elif fault == 'eof-order':
                        operation, body = 110, [[7, 1, 1], 2, []]
                    elif fault == 'failure':
                        operation, body = 110, [[7, 1, 1], 1, ['x' * 257]]
                    elif fault == 'terminal-world':
                        operation, body = 111, [8, 0, 'cancelled']
                    await socket.send(notification(operation, body))
                    if fault == 'credit':
                        await socket.send(notification(109, [[7, 1, 1], 2, b'\x08']))
                    if fault == 'payload':
                        await socket.send(reply(ping, []))
                        cancel = cbor.decode(await socket.recv())
                        self.assertEqual(cancel[4], 32)
                        await socket.send(reply(cancel, []))
                        cancelled.set()
                    await socket.wait_closed()
                client = await self.client(handler, capabilities=(Capability.INVOKE,))
                world = client.world_with_schemas(1, contracts())
                call = await world.callable(TYPE).start('output')
                scope = await call.streams()
                receiver = await scope.receiver(await call.wait())
                if fault == 'payload':
                    await client._request(None, 1, [])
                    with self.assertRaises(ValueError):
                        await receiver.recv()
                    self.assertEqual(scope.reason, 'local_cancelled')
                    await asyncio.wait_for(cancelled.wait(), 2)
                else:
                    with self.assertRaises(ProtocolError):
                        await client._request(None, 1, [])
                    with self.assertRaises(StreamError):
                        await receiver.recv()
                await client.close()

    async def test_interrupted_accepted_send_withdraws_without_refunding_or_replaying(self):
        seen = asyncio.Event()
        async def handler(socket):
            request = cbor.decode(await socket.recv())
            await socket.send(notification(106, [request[2], 7, 0]))
            await socket.send(notification(107, [[7, 0, 1], 0, 64, 1]))
            await socket.send(notification(108, [[7, 0, 1], 1]))
            item = cbor.decode(await socket.recv())
            self.assertEqual((item[4], cbor.decode(item[5])), (29, [[7, 0, 1], 1, b'\x07']))
            seen.set()
            cancel = cbor.decode(await socket.recv())
            self.assertEqual(cancel[4], 32)
            await socket.send(reply(cancel, []))
            await socket.send(reply(item, []))  # Late acceptance releases its reserved slot.
            await socket.send(notification(111, [7, 0, 'stream_cancelled']))
            await socket.send(reply(request, ['cancelled', 'cancelled'], kind=2))
            await socket.wait_closed()
        client = await self.client(handler, Config(max_pending=1, stream_pending=1), capabilities=(Capability.INVOKE,))
        call = await client.world_with_schemas(1, contracts()).callable(TYPE).start('sum', (1,))
        scope = await call.streams()
        sender = await scope.sender(1)
        sending = asyncio.create_task(sender.send(7))
        await seen.wait()
        sending.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await sending
        with self.assertRaises(StreamError):
            await sender.send(8)
        with self.assertRaises(RemoteError):
            await call.wait()
        self.assertFalse(client._closed, client.failure)
        self.assertFalse(client._stream_pending)
        self.assertEqual(client._stream_slots._value, 1)

    async def test_cancel_before_credit_has_no_send_effect(self):
        async def handler(socket):
            request = cbor.decode(await socket.recv())
            await socket.send(notification(106, [request[2], 7, 0]))
            await socket.send(notification(107, [[7, 0, 1], 0, 64, 1]))
            ping = cbor.decode(await socket.recv())
            self.assertEqual(ping[4], 1)
            await socket.send(reply(ping, []))
            ping = cbor.decode(await socket.recv())
            await socket.send(notification(108, [[7, 0, 1], 1]))
            await socket.send(reply(ping, []))
            item = cbor.decode(await socket.recv())
            self.assertEqual(cbor.decode(item[5]), [[7, 0, 1], 1, b'\x08'])
            await socket.send(reply(item, []))
            end = cbor.decode(await socket.recv())
            self.assertEqual((end[4], cbor.decode(end[5])), (30, [[7, 0, 1], 2, []]))
            await socket.send(reply(end, []))
            await socket.send(reply(request, [b'\x08']))
            await socket.send(notification(111, [7, 0, 'completed']))
            await socket.wait_closed()
        client = await self.client(handler, capabilities=(Capability.INVOKE,))
        call = await client.world_with_schemas(1, contracts()).callable(TYPE).start('sum', (1,))
        scope = await call.streams()
        sender = await scope.sender(1)
        sending = asyncio.create_task(sender.send(7))
        await client._request(None, 1, [])
        sending.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await sending
        self.assertIsNone(scope.reason)
        await client._request(None, 1, [])
        await sender.send(8)
        await sender.close()
        self.assertEqual(await call.wait(), 8)
        self.assertEqual(await scope.ended(), 'completed')

    async def test_cancelled_scope_admission_wait_queues_call_withdrawal(self):
        seen, cancelled = asyncio.Event(), asyncio.Event()
        async def handler(socket):
            request = cbor.decode(await socket.recv())
            seen.set()
            cancel = cbor.decode(await socket.recv())
            self.assertEqual((cancel[4], cbor.decode(cancel[5])), (21, [request[2]]))
            await socket.send(reply(cancel, True))
            await socket.send(reply(request, ['cancelled', 'cancelled'], kind=2))
            cancelled.set()
            await socket.wait_closed()
        client = await self.client(handler, Config(max_pending=1), capabilities=(Capability.INVOKE,))
        call = await client.world_with_schemas(1, contracts()).callable(TYPE).start('sum', (1,))
        waiting = asyncio.create_task(call.streams())
        await seen.wait()
        await asyncio.sleep(0)  # Let the admission coroutine enter its cancellable wait.
        waiting.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await waiting
        await asyncio.wait_for(cancelled.wait(), 2)
        with self.assertRaises(RemoteError):
            await call.wait()
        self.assertFalse(client._streams.pending)
        self.assertFalse(client._closed, client.failure)
