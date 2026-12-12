"""Adversarial HTTP bodies alongside an independent live WebSocket reader."""

import asyncio
import hashlib

import httpx

from framework_sdk import BusyError, Capability, Config, HttpError, ProtocolError
from framework_sdk import Blob
from framework_sdk import _cbor as cbor
from test_execution_peer import WORKER, contracts
from test_peer import PeerFixture, reply

TOKEN = b"t" * 24


def reference(request, data, **changes):
    frame = [1, 1, request[2], [1], 20 | 0x8000, cbor.encode([TOKEN, len(data)])]
    for index, value in changes.items():
        frame[int(index)] = value
    return cbor.encode(frame)


class TransferPeerTests(PeerFixture):
    async def asyncSetUp(self):
        loop = asyncio.get_running_loop()
        previous = loop.get_exception_handler()
        errors = []
        loop.set_exception_handler(lambda _, ctx: errors.append(ctx))
        async def verify():
            await asyncio.sleep(0)
            loop.set_exception_handler(previous)
            self.assertEqual(errors, [], "background HTTP task/future failed")
        self.addAsyncCleanup(verify)

    def transport(self, client, handler):
        client._http._transport = httpx.AsyncClient(transport=httpx.MockTransport(handler),
            headers={"x-framework-session": bytes(24).hex()})

    async def test_slow_download_preserves_controls_and_bounded_admission(self):
        started, release = asyncio.Event(), asyncio.Event()
        data = cbor.encode([b"finite"])
        async def http(request):
            self.assertEqual(request.headers["x-framework-id"], "2")
            self.assertEqual(request.headers["x-framework-world"], "1")
            self.assertEqual(request.headers["x-framework-operation"], "20")
            self.assertEqual(request.headers["x-framework-kind"], "1")
            self.assertEqual(request.headers["x-framework-session"], bytes(24).hex())
            started.set()
            await release.wait()
            return httpx.Response(200, content=data, headers={"x-framework-sha256": hashlib.sha256(data).hexdigest()})
        async def peer(socket):
            request = cbor.decode(await socket.recv())
            await socket.send(reference(request, data))
            control = cbor.decode(await socket.recv())
            self.assertEqual(control[4], 21)
            await socket.send(reply(control, True))
            await socket.wait_closed()
        client = await self.client(peer, Config(max_pending=1, max_transfers=1), http=True)
        self.transport(client, http)
        task = asyncio.create_task(client._request(1, 20, []))
        await started.wait()
        self.assertTrue(await client._request(1, 21, [2], control=True))
        with self.assertRaises(BusyError):
            await client._request(None, 1, [])
        release.set()
        self.assertEqual(await task, [b"finite"])

    async def test_integrity_length_status_and_redirect_fail_only_affected_wait(self):
        for fault in ("hash", "length", "redirect", "expired", "encoding", "truncated"):
            with self.subTest(fault=fault):
                data = cbor.encode([b"finite"])
                async def http(request):
                    headers = {"x-framework-sha256": hashlib.sha256(data).hexdigest(), "content-length": str(len(data))}
                    status, payload = 200, data
                    if fault == "hash":
                        headers["x-framework-sha256"] = "0" * 64
                    elif fault == "length":
                        headers["content-length"] = str(len(data) + 1)
                    elif fault == "truncated":
                        payload = data[:-1]
                    elif fault == "encoding":
                        headers["content-encoding"] = "unsupported"
                    elif fault == "redirect":
                        status, headers["location"] = 307, "http://untrusted.invalid/"
                    else:
                        status = 404
                    return httpx.Response(status, content=payload, headers=headers)
                async def peer(socket):
                    request = cbor.decode(await socket.recv())
                    await socket.send(reference(request, data))
                    control = cbor.decode(await socket.recv())
                    await socket.send(reply(control, []))
                    await socket.wait_closed()
                client = await self.client(peer, http=True)
                self.transport(client, http)
                with self.assertRaises((HttpError, ProtocolError)):
                    await client._request(1, 20, [])
                self.assertEqual(await client._request(None, 1, []), [])
                await client.close()

    async def test_invalid_reference_context_never_reaches_http(self):
        for fault in ("kind", "world", "id", "operation", "token", "size", "duplicate"):
            with self.subTest(fault=fault):
                async def peer(socket):
                    request = cbor.decode(await socket.recv())
                    frame = cbor.decode(reference(request, b"x"))
                    if fault == "kind":
                        frame[1] = 2
                    elif fault == "world":
                        frame[3] = [2]
                    elif fault == "id":
                        frame[2] += 1
                    elif fault == "operation":
                        frame[4] = 0x8001
                    elif fault == "token":
                        frame[5] = cbor.encode([b"short", 1])
                    elif fault == "size":
                        frame[5] = cbor.encode([TOKEN, 2**31 + 1])
                    await socket.send(cbor.encode(frame))
                    if fault == "duplicate":
                        await socket.send(cbor.encode(frame))
                    await socket.wait_closed()
                client = await self.client(peer, http=True)
                requests = []
                async def http(request):
                    requests.append(request)
                    await asyncio.Event().wait()
                self.transport(client, http)
                with self.assertRaises(ProtocolError):
                    await client._request(1, 20, [])
                if fault != "duplicate":
                    self.assertEqual(requests, [])
                await client.close()

    async def test_cancelled_upload_withdraws_before_allocating_request_id(self):
        started = asyncio.Event()
        calls = []
        async def http(request):
            calls.append(request.method)
            if request.method == "PUT":
                self.assertEqual(request.headers["x-framework-kind"], "0")
                started.set()
                await asyncio.Event().wait()
            return httpx.Response(204)
        async def peer(socket):
            request = cbor.decode(await socket.recv())
            self.assertEqual(request[2:5], [2, [], 1])
            await socket.send(reply(request, []))
            await socket.wait_closed()
        client = await self.client(peer, http=True)
        self.transport(client, http)
        task = asyncio.create_task(client._request(1, 20, [b"x" * (600 * 1024)]))
        await started.wait()
        task.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await task
        self.assertEqual(calls, ["PUT", "DELETE"])
        self.assertEqual(client._next_id, 2)
        self.assertEqual(await client._request(None, 1, []), [])

    async def test_download_timeout_releases_admission_and_http_slot(self):
        attempts = []
        async def http(request):
            attempts.append(request)
            await asyncio.Event().wait()
        async def peer(socket):
            request = cbor.decode(await socket.recv())
            await socket.send(reference(request, b"x"))
            following = cbor.decode(await socket.recv())
            await socket.send(reply(following, []))
            await socket.wait_closed()
        client = await self.client(peer, Config(request_timeout=0.1, max_transfers=1), http=True)
        self.transport(client, http)
        _, future = await client._start_request(1, 20, [])
        with self.assertRaises(TimeoutError):
            await future
        self.assertEqual(client._http.active, {})
        self.assertEqual(len(attempts), 1)
        self.assertEqual(await client._request(None, 1, []), [])

    async def test_blob_range_metadata_and_full_digest_are_checked(self):
        for fault in ("offset", "total", "end", "digest", "body", "integrity"):
            with self.subTest(fault=fault):
                async def peer(socket):
                    await socket.wait_closed()
                client = await self.client(peer, http=True)
                world = client.world_with_schemas(1, contracts())
                data = b"asset"
                blob = Blob(world._scope, hashlib.sha256(data).digest())
                async def http(request):
                    headers = {"content-range": "bytes 0-4/5", "x-framework-sha256": blob.key.hex(),
                               "content-length": "5"}
                    payload = data
                    if fault == "offset":
                        headers["content-range"] = "bytes 1-4/5"
                    elif fault == "total":
                        headers["content-range"] = "bytes 0-4/999999999999"
                    elif fault == "end":
                        headers["content-range"] = "bytes 0-3/5"
                    elif fault == "digest":
                        headers["x-framework-sha256"] = "0" * 64
                    elif fault == "body":
                        payload = b"more than five bytes"
                    else:
                        payload = b"wrong"
                    return httpx.Response(206, content=payload, headers=headers)
                self.transport(client, http)
                with self.assertRaises(ProtocolError):
                    _ = [c async for c in world.blobs.read(blob)]
                await client.close()

    async def test_dispatch_identity_is_reserved_before_download_and_cancel_is_sticky(self):
        started, release = asyncio.Event(), asyncio.Event()
        registry = contracts()
        body = [1, [], WORKER, registry.fingerprint(WORKER), "read", b"\x80", 30000]
        data = cbor.encode(body)
        observed = []
        async def http(request):
            started.set()
            await release.wait()
            return httpx.Response(200, content=data, headers={"x-framework-sha256": hashlib.sha256(data).hexdigest()})
        async def peer(socket):
            request = cbor.decode(await socket.recv())
            await socket.send(reply(request, [1, 1]))
            await socket.send(cbor.encode([1, 0, 1, [1], 22 | 0x8000, cbor.encode([TOKEN, len(data)])]))
            await started.wait()
            await socket.send(cbor.encode([1, 3, 0, [1], 101, cbor.encode([1, "cancelled"])]))
            await socket.send(cbor.encode([1, 0, 2, [1], 22, data]))
            first = cbor.decode(await socket.recv())
            self.assertEqual(first[2], 2)
            release.set()
            second = cbor.decode(await socket.recv())
            self.assertEqual(second[2], 1)
            finished.set()
            await socket.wait_closed()
        finished = asyncio.Event()
        client = await self.client(peer, capabilities=(Capability.EXECUTE,), http=True)
        self.transport(client, http)
        world = client.world_with_schemas(1, registry)
        async def implementation(context, method, arguments):
            observed.append(context.cancellation.reason)
            return 7
        registration = await world.register(WORKER, implementation)
        registration.active = False
        await asyncio.wait_for(finished.wait(), 2)
        self.assertEqual(observed, [None, "cancelled"])

    async def test_preparing_dispatch_rejects_foreign_world_cancellation_immediately(self):
        started = asyncio.Event()
        async def http(request):
            started.set()
            await asyncio.Event().wait()
        async def peer(socket):
            await socket.recv()
            await socket.send(cbor.encode([1, 0, 1, [1], 22 | 0x8000, cbor.encode([TOKEN, 1])]))
            await started.wait()
            # Use a second authorized world so generic envelope checks cannot
            # substitute for exact dispatch-world cancellation validation.
            await socket.send(cbor.encode([1, 3, 0, [2], 101, cbor.encode([1, "cancelled"])]))
            await socket.wait_closed()
        client = await self.client(peer, capabilities=(Capability.EXECUTE,), http=True, worlds=(1, 2))
        self.transport(client, http)
        with self.assertRaises(ProtocolError):
            await client._request(None, 1, [])
