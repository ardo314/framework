"""Installed SDK against a runtime HTTP/WebSocket host and independent plugin."""

import asyncio
import hashlib
from types import SimpleNamespace
import unittest

from framework_sdk import (Blob, Capability, Client, Config, HttpError, ProtocolError,
                           ValueError)
from test_generated import generated
from test_runtime import TOKEN, READ_TOKEN, URL

ROOT = "test:python-transfers@1.0.0/"


async def retry_blob_read(action):
    # Retry immutable reads only; consumers must restart with fresh buffers.
    return await retry_blob_busy(action)


async def retry_blob_busy(action):
    # Checkpoints can briefly reserve blob storage. Retry only explicit 429
    # rejections in test setup, never ambiguous failures or surrounding calls.
    return await _retry_http(action, (429,))


async def upload_fixture_blob(world, payload: bytes):
    # This fixture PUT is content-addressed and idempotent. A lost response
    # may mean it succeeded, so retry the same bytes in the same world.
    return await _retry_http(lambda: world.blobs.upload_bytes(payload), (0, 429))


async def upload_fixture_chunks(world, chunks):
    # The streaming fixture also has fixed immutable content. Restart from the
    # beginning on a lost response or busy rejection, using the same world,
    # length and digest. The interleaved lifecycle operations are read-only.
    chunks = tuple(chunks)
    digest = hashlib.sha256()
    for chunk in chunks:
        digest.update(chunk)
    length, key = sum(map(len, chunks)), digest.digest()

    async def source():
        for chunk in chunks:
            await world.lifecycle()
            yield chunk

    return await _retry_http(lambda: world.blobs.upload(source(), length=length, sha256=key), (0, 429))


async def _retry_http(action, statuses):
    deadline = asyncio.get_running_loop().time() + 5
    while True:
        try:
            return await action()
        except HttpError as error:
            if error.status not in statuses or asyncio.get_running_loop().time() >= deadline:
                raise
            await asyncio.sleep(.01)


async def read_range(world, *args):
    return await retry_blob_read(lambda: world.blobs.read_range(*args))


async def read_chunks(world, blob):
    async def consume():
        return [chunk async for chunk in world.blobs.read(blob)]
    return await retry_blob_read(consume)


class BlobReadRetryTests(unittest.IsolatedAsyncioTestCase):
    async def test_fixture_put_retries_lost_response_with_identical_content_only(self):
        payload = b"fixture data"
        for status in (0, 429, 403, 500):
            attempts = []

            async def upload(data):
                attempts.append(data)
                if len(attempts) == 1:
                    raise HttpError(status, "fixture failure")
                return "blob"

            world = SimpleNamespace(blobs=SimpleNamespace(upload_bytes=upload))
            if status in (0, 429):
                self.assertEqual(await upload_fixture_blob(world, payload), "blob")
                self.assertEqual(attempts, [payload, payload])
            else:
                with self.assertRaises(HttpError) as error:
                    await upload_fixture_blob(world, payload)
                self.assertEqual(error.exception.status, status)
                self.assertEqual(attempts, [payload])

    async def test_upload_setup_retries_only_explicit_busy_rejections(self):
        for failure in (HttpError(429, "busy"), HttpError(0, "lost response"), HttpError(403, "forbidden"),
                        HttpError(500, "failed"), ConnectionError("lost response")):
            attempts = 0
            async def upload():
                nonlocal attempts
                attempts += 1
                if attempts == 1:
                    raise failure
                return "blob"
            if isinstance(failure, HttpError) and failure.status == 429:
                self.assertEqual(await retry_blob_busy(upload), "blob")
                self.assertEqual(attempts, 2)
            else:
                with self.assertRaises(type(failure)) as error:
                    await retry_blob_busy(upload)
                self.assertIs(error.exception, failure)
                self.assertEqual(attempts, 1)

    async def test_streaming_fixture_restarts_identical_content_only(self):
        chunks = [b"first", b"last"]
        for status in (0, 429, 403, 500):
            attempts = []
            controls = []

            async def lifecycle():
                controls.append(None)

            async def upload(source, *, length, sha256):
                received = []
                attempts.append((length, sha256, received))
                async for chunk in source:
                    received.append(chunk)
                    if len(attempts) == 1:
                        raise HttpError(status, "fixture failure")
                return "blob"

            world = SimpleNamespace(lifecycle=lifecycle, blobs=SimpleNamespace(upload=upload))
            expected = (len(b"".join(chunks)), hashlib.sha256(b"".join(chunks)).digest())
            if status in (0, 429):
                self.assertEqual(await upload_fixture_chunks(world, chunks), "blob")
                self.assertEqual(attempts, [(*expected, [chunks[0]]), (*expected, chunks)])
                self.assertEqual(len(controls), 3)
            else:
                with self.assertRaises(HttpError) as error:
                    await upload_fixture_chunks(world, chunks)
                self.assertEqual(error.exception.status, status)
                self.assertEqual(attempts, [(*expected, [chunks[0]])])
                self.assertEqual(len(controls), 1)

    async def test_checkpoint_contention_restarts_without_duplicate_chunks(self):
        attempts = 0
        async def read(_blob):
            nonlocal attempts
            attempts += 1
            yield b"first"
            if attempts == 1:
                raise HttpError(429, "checkpoint in progress")
            yield b"last"
        world = SimpleNamespace(blobs=SimpleNamespace(read=read))
        self.assertEqual(await read_chunks(world, None), [b"first", b"last"])
        self.assertEqual(attempts, 2)

    async def test_permanent_read_errors_are_not_retried(self):
        attempts = 0
        failure = HttpError(404, "no world grant")
        async def read():
            nonlocal attempts
            attempts += 1
            raise failure
        with self.assertRaises(HttpError) as error:
            await retry_blob_read(read)
        self.assertIs(error.exception, failure)
        self.assertEqual(attempts, 1)


@unittest.skipUnless(generated and URL, "run tests/run_conformance.py for HTTP acceptance")
class TransferTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        loop = asyncio.get_running_loop()
        previous = loop.get_exception_handler()
        self.errors = []
        loop.set_exception_handler(lambda _, ctx: self.errors.append(ctx))
        async def verify():
            await asyncio.sleep(0)
            loop.set_exception_handler(previous)
            self.assertEqual(self.errors, [], "background HTTP task/future failed")
        self.addAsyncCleanup(verify)
        self.client = await Client.connect(URL, TOKEN, list(Capability))
        self.addAsyncCleanup(self.client.close)
        self.world = await self.client.world(2)
        self.schema = generated.test_python_transfers_v1_0_0

    async def test_bidirectional_bulk_generated_dynamic_nested_and_legacy(self):
        plugin = await Client.connect(URL, TOKEN, [Capability.EXECUTE, Capability.INVOKE])
        self.addAsyncCleanup(plugin.close)
        local = plugin.world_with_schemas(2, generated.SCHEMAS)
        await self.world.declare_service(ROOT + "worker")
        async def echo(context, value):
            return value
        async def relay(context, value):
            return await self.schema.fixture_worker.Client(context.world).echo(value=value)
        registration = await self.schema.worker.register(local, dict(echo=echo, relay=relay))
        self.addAsyncCleanup(registration.unregister)
        await local.ready()
        payload = bytes(range(256)) * 8192
        for value in (b"inline", payload):
            self.assertEqual(await self.schema.fixture_worker.Client(self.world).echo(value=value), value)
            self.assertEqual(await self.schema.worker.Client(self.world).echo(value=value), value)
            self.assertEqual(await self.schema.fixture_worker.Client(self.world).relay(value=value), value)
            self.assertEqual(await self.world.callable(ROOT + "worker").call("relay", (value,)), value)
        # A legacy caller remains usable for small values and rejects oversize input locally.
        legacy = await Client.connect(URL, TOKEN, [Capability.READ, Capability.INVOKE],
                                      config=Config(http_transfers=False))
        self.addAsyncCleanup(legacy.close)
        old = await legacy.world(2)
        self.assertIsNone(legacy._http)
        self.assertEqual(await old.callable(ROOT + "worker").call("echo", (b"legacy",)), b"legacy")
        with self.assertRaises((ProtocolError, ValueError)):
            await old.callable(ROOT + "worker").call("echo", (payload,))

    async def test_incremental_blob_upload_ranges_digest_and_world_isolation(self):
        chunks = [bytes([n % 256]) * 65536 for n in range(33)]
        payload = b"".join(chunks)
        blob = await upload_fixture_chunks(self.world, chunks)
        result = await read_range(self.world, blob, 65530, 20)
        self.assertEqual((result.data, result.offset, result.total), (payload[65530:65550], 65530, len(payload)))
        tail = await read_range(self.world, blob, len(payload) - 3)
        self.assertEqual(tail.data, payload[-3:])
        self.assertEqual(b"".join(await read_chunks(self.world, blob)), payload)
        self.assertTrue(all(len(c) <= 65536 for c in await read_chunks(self.world, blob)))
        other = await self.client.world(1)
        with self.assertRaises(ValueError):
            await read_range(other, blob, 0)
        with self.assertRaises(HttpError) as error:
            await read_range(other, Blob(other._scope, blob.key), 0)
        self.assertEqual(error.exception.status, 404)  # A digest alone grants no access.
        with self.assertRaises(HttpError) as error:
            await read_range(self.world, blob, len(payload))
        self.assertEqual(error.exception.status, 416)
        fresh = await Client.connect(URL, TOKEN)
        self.addAsyncCleanup(fresh.close)
        rebound = await fresh.world(2)
        with self.assertRaises(ValueError):
            await read_range(rebound, blob, 0)
        self.assertEqual((await read_range(rebound, Blob(rebound._scope, blob.key), 0, 3)).data, payload[:3])

    async def test_blob_empty_integrity_invalid_chunks_capabilities_and_disconnect(self):
        blob = await retry_blob_busy(lambda: self.world.blobs.upload_bytes(b""))
        self.assertEqual(await read_chunks(self.world, blob), [])
        async def wrong():
            yield b"bad"
        with self.assertRaises((ValueError, HttpError)):
            await self.world.blobs.upload(wrong(), length=3, sha256=bytes(32))
        async def oversized():
            yield b"x" * 65537
        with self.assertRaises(ValueError):
            await self.world.blobs.upload(oversized(), length=65537, sha256=bytes(32))
        read_client = await Client.connect(URL, READ_TOKEN, [Capability.READ])
        self.addAsyncCleanup(read_client.close)
        readonly = await read_client.world(1)
        with self.assertRaises(HttpError) as error:
            await readonly.blobs.upload_bytes(b"forbidden")
        self.assertEqual(error.exception.status, 403)
        # Disconnect aborts an incremental producer without retaining a background worker.
        started = asyncio.Event()
        async def stalled():
            started.set()
            await asyncio.Event().wait()
            yield b"x"
        task = asyncio.create_task(self.world.blobs.upload(stalled(), length=1, sha256=hashlib.sha256(b"x").digest()))
        await asyncio.wait_for(started.wait(), 2)
        await self.client.close()
        with self.assertRaises(asyncio.CancelledError):
            await task
