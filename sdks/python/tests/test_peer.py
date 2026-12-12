"""Adversarial peer tests exercise correlation and bounded teardown deterministically."""

import asyncio
import unittest

from websockets.asyncio.server import serve

from framework_sdk import BusyError, Client, ClosedError, Config, ProtocolError
from framework_sdk import _cbor as cbor

TOKEN = "peer-test-credential-never-used-outside-tests"


def reply(request, body, *, kind=1, world=None, operation=None):
    return cbor.encode([1, kind, request[2], request[3] if world is None else world,
                        request[4] if operation is None else operation, cbor.encode(body)])


def notification():
    return cbor.encode([1, 3, 0, [1], 100, cbor.encode([1, 1])])


class PeerFixture(unittest.IsolatedAsyncioTestCase):
    async def client(self, handler, config=Config(), capabilities=(0, 1), *, http=False, worlds=(1,)):
        async def handshake(socket):
            hello = cbor.decode(await socket.recv())
            self.assertEqual(hello[:5], [1, 0, 1, [], 0])
            caps = bytes(sorted(capabilities))
            profiles = ["framework-value-cbor-v1"]
            if config.http_transfers:
                profiles.append("framework-value-cbor-v1+http-v1")
            self.assertEqual(cbor.decode(hello[5]), [TOKEN, [1], profiles, caps])
            profile = "framework-value-cbor-v1+http-v1" if http else "framework-value-cbor-v1"
            await socket.send(reply(hello, [bytes(24), caps, list(worlds), 1024 * 1024, 32, profile]))
            await handler(socket)

        server = await serve(handshake, "127.0.0.1", 0, compression=None)
        async def stop():
            server.close()
            await server.wait_closed()
        self.addAsyncCleanup(stop)
        address = server.sockets[0].getsockname()[1]
        client = await Client.connect(f"ws://127.0.0.1:{address}", TOKEN, capabilities, config=config)
        self.addAsyncCleanup(client.close)
        return client


class PeerTests(PeerFixture):
    async def test_out_of_order_replies_and_interleaved_notification(self):
        async def handler(socket):
            first = cbor.decode(await socket.recv())
            second = cbor.decode(await socket.recv())
            self.assertEqual([first[2], second[2]], [2, 3])
            await socket.send(notification())
            await socket.send(reply(second, [20]))
            await socket.send(reply(first, [10]))
            await socket.wait_closed()
        client = await self.client(handler)
        results = await asyncio.gather(client._request(None, 1, []), client._request(None, 1, []))
        self.assertEqual(results, [[10], [20]])
        event = await client.next_notification()
        self.assertEqual((event.world, event.operation, event.body), (1, 100, (1, 1)))

    async def test_malformed_direction_context_and_envelopes_fail_pending_work(self):
        for fault in ("operation", "world", "id", "kind", "text", "trailing", "world-option"):
            with self.subTest(fault=fault):
                async def handler(socket):
                    request = cbor.decode(await socket.recv())
                    if fault == "text":
                        data = "unsupported text"
                    elif fault == "trailing":
                        data = reply(request, []) + b"\x00"
                    else:
                        frame = [1, 1, request[2], request[3], request[4], cbor.encode([])]
                        if fault == "operation":
                            frame[4] = 4
                        elif fault == "world":
                            frame[3] = [2]
                        elif fault == "world-option":
                            frame[3] = [1, 2]
                        elif fault == "id":
                            frame[2] += 1
                        elif fault == "kind":
                            frame[1] = 0
                        data = cbor.encode(frame)
                    await socket.send(data)
                    await socket.wait_closed()
                client = await self.client(handler)
                with self.assertRaises(ProtocolError):
                    await client._request(None, 1, [])
                with self.assertRaises(ClosedError):
                    await client._request(None, 1, [])
                await client.close()

    async def test_cancelled_and_timed_out_requests_retain_bounded_admission(self):
        for cancel in (True, False):
            with self.subTest(cancel=cancel):
                seen = asyncio.Event()
                release = asyncio.Event()
                async def handler(socket):
                    abandoned = cbor.decode(await socket.recv())
                    seen.set()
                    await release.wait()
                    await socket.send(reply(abandoned, [1]))
                    await socket.send(notification())
                    following = cbor.decode(await socket.recv())
                    self.assertEqual([abandoned[2], following[2]], [2, 3])
                    await socket.send(reply(following, [2]))
                    await socket.wait_closed()
                client = await self.client(handler, Config(max_pending=1, request_timeout=0.2))
                task = asyncio.create_task(client._request(None, 1, []))
                await seen.wait()
                if cancel:
                    task.cancel()
                with self.assertRaises(asyncio.CancelledError if cancel else TimeoutError):
                    await task
                with self.assertRaises(BusyError):
                    await client._request(None, 1, [])
                release.set()
                await client.next_notification()  # Reader has consumed the abandoned reply.
                self.assertEqual(await client._request(None, 1, []), [2])
                await client.close()

    async def test_notification_overflow_closes_instead_of_silently_losing_state(self):
        async def handler(socket):
            await socket.recv()
            await socket.send(notification())
            await socket.send(notification())
            await socket.wait_closed()
        client = await self.client(handler, Config(notification_capacity=1))
        with self.assertRaises(ClosedError):
            await client._request(None, 1, [])
        self.assertIn("overflow", str(client.failure))

    async def test_disconnect_fails_waiters_and_does_not_replay(self):
        received = []
        async def handler(socket):
            received.append(cbor.decode(await socket.recv()))
            await socket.close()
        client = await self.client(handler)
        with self.assertRaises(ClosedError):
            await client._request(None, 1, [])
        with self.assertRaises(ClosedError):
            await client._request(None, 1, [])
        self.assertEqual(len(received), 1)

    async def test_invalid_handshake_is_rejected_and_socket_closed(self):
        for field, value in ((0, b"short"), (1, b"\x05"), (2, [1, 1]),
                             (3, 0), (4, 0), (5, "unknown-profile")):
            with self.subTest(field=field):
                closed = asyncio.Event()
                async def handler(socket):
                    request = cbor.decode(await socket.recv())
                    body = [bytes(24), b"\x00\x01", [1], 1024 * 1024, 32, "framework-value-cbor-v1"]
                    body[field] = value
                    await socket.send(reply(request, body))
                    await socket.wait_closed()
                    closed.set()
                async with serve(handler, "127.0.0.1", 0, compression=None) as server:
                    port = server.sockets[0].getsockname()[1]
                    with self.assertRaises(ProtocolError):
                        await Client.connect(f"ws://127.0.0.1:{port}", TOKEN)
                    await asyncio.wait_for(closed.wait(), 2)

    async def test_failure_waiters_receive_detached_exceptions(self):
        async def handler(socket):
            await socket.recv()
            await socket.recv()
            await socket.send(b"\xff")
            await socket.wait_closed()
        client = await self.client(handler)
        results = await asyncio.gather(client._request(None, 1, []), client._request(None, 1, []),
                                       return_exceptions=True)
        self.assertTrue(all(type(error) is ProtocolError for error in results))
        self.assertIsNot(results[0], results[1])
        self.assertIsNot(results[0], client.failure)
        self.assertIsNone(client.failure.__traceback__)


if __name__ == "__main__":
    unittest.main()
