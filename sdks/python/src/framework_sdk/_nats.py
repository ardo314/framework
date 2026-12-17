"""Bounded Core NATS duplex transport with a one-use runtime bootstrap."""
import asyncio
import re
from urllib.parse import urlsplit

import httpx
import nats

from .errors import ClosedError, ProtocolError, RemoteError, ValueError


class Socket:
    def __init__(self, url, config):
        parsed = urlsplit(url)
        if (parsed.scheme not in ("http", "https") or not parsed.hostname
                or parsed.username or parsed.password or parsed.path != "/v2/sessions"
                or parsed.query or parsed.fragment):
            raise ValueError("invalid runtime session endpoint")
        self.url = url
        self.https = parsed.scheme == "https"
        self.config = config
        self.queue = asyncio.Queue(config.notification_capacity)
        self.connection = None
        self.input = None
        self.sent = 0
        self.received = 0
        self.closed = False
        self.lock = asyncio.Lock()
        self.idle_timeout = config.request_timeout
        self.last_activity = asyncio.get_running_loop().time()

    def _fail(self):
        self.closed = True
        if self.queue.full():
            self.queue.get_nowait()
        self.queue.put_nowait(None)

    async def _disconnected(self):
        self._fail()

    async def _error(self, _error):
        self._fail()
        if self.connection is not None:
            await self.connection.close()

    async def _bootstrap(self, hello):
        async with httpx.AsyncClient(trust_env=False, follow_redirects=False,
                                    verify=self.https, timeout=self.config.request_timeout) as http:
            async with http.stream("POST", self.url, content=hello,
                                   headers={"content-type": "application/octet-stream"}) as response:
                body = bytearray()
                async for data in response.aiter_bytes():
                    if len(body) + len(data) > 8192:
                        raise ProtocolError("session descriptor exceeds limit")
                    body.extend(data)
                if response.status_code != 200:
                    if response.status_code == 401:
                        from . import _cbor as cbor
                        envelope = cbor.array(cbor.decode(bytes(body)),6)
                        fields = cbor.array(cbor.decode(cbor.binary(envelope[5])),2)
                        raise RemoteError(cbor.text(fields[0]),cbor.text(fields[1]))
                    raise ClosedError("session bootstrap rejected")
        import json
        descriptor = json.loads(body)
        idle = descriptor.get("idle_timeout_ms")
        if type(idle) is not int or not 1 <= idle <= 10_800_000:
            raise ProtocolError("invalid transport idle timeout")
        self.idle_timeout = idle / 1000
        route = re.fullmatch(r"fw\.v2\.([0-9a-f]{48})\.in", descriptor.get("input", ""))
        if (route is None or descriptor.get("output") != f"fw.v2.{route[1]}.out"
                or type(descriptor.get("token")) is not str):
            raise ProtocolError("invalid session descriptor")
        self.input = descriptor["input"]
        self.connection = await nats.connect(
            servers=[descriptor["url"]], token=descriptor["token"], allow_reconnect=False,
            connect_timeout=self.config.request_timeout, pending_size=self.config.max_message_bytes,
            disconnected_cb=self._disconnected, error_cb=self._error)
        await self.connection.subscribe(descriptor["output"], cb=self._message,
                                        pending_msgs_limit=self.config.notification_capacity,
                                        pending_bytes_limit=self.config.max_message_bytes * self.config.notification_capacity)
        await self.connection.flush(timeout=self.config.request_timeout)
        if self.closed:
            await self.connection.close()
            raise ClosedError("connection closed during bootstrap")
        await self._publish(b"", "ready")

    async def _publish(self, data, control=None):
        if self.closed or self.connection is None or not self.connection.is_connected:
            raise ClosedError("NATS connection closed")
        self.sent += 1
        if self.sent > (1 << 64) - 1:
            raise ClosedError("transport sequence exhausted")
        headers = {"Framework-Sequence": str(self.sent)}
        if control is not None:
            headers["Framework-Control"] = control
        await self.connection.publish(self.input, data, headers=headers)

    async def _message(self, message):
        try:
            headers = message.headers or {}
            if (headers.get("Framework-Sequence") != str(self.received + 1)
                    or len(message.data) > self.config.max_message_bytes):
                raise ProtocolError("transport sequence gap or payload overflow")
            self.received += 1
            self.last_activity = asyncio.get_running_loop().time()
            control = headers.get("Framework-Control")
            if control == "ping":
                if len(message.data) != 8:
                    raise ProtocolError("invalid heartbeat challenge")
                async with self.lock:
                    await self._publish(message.data, "pong")
            elif control is None:
                self.queue.put_nowait(message.data)
            else:
                await self.close()
        except (Exception, asyncio.CancelledError):
            self._fail()
            # Closing the connection from its own subscription callback is safe;
            # it never waits for this callback to finish via drain().
            if self.connection is not None:
                await self.connection.close()

    async def send(self, data):
        if type(data) is not bytes or len(data) > self.config.max_message_bytes:
            raise ProtocolError("invalid transport payload")
        async with self.lock:
            try:
                if self.connection is None:
                    await self._bootstrap(data)
                else:
                    await self._publish(data)
            except (ClosedError, ProtocolError, RemoteError, asyncio.CancelledError):
                raise
            except Exception:
                self._fail()
                if self.connection is not None:
                    await self.connection.close()
                raise ClosedError("NATS session transport failed") from None

    def __aiter__(self):
        return self

    async def __anext__(self):
        while True:
            remaining = self.last_activity + self.idle_timeout - asyncio.get_running_loop().time()
            if remaining <= 0:
                await self.close()
                raise StopAsyncIteration
            try:
                data = await asyncio.wait_for(self.queue.get(), remaining)
                break
            except TimeoutError:
                continue
        if data is None:
            raise StopAsyncIteration
        return data

    async def close(self):
        if not self.closed:
            if self.connection is not None and self.connection.is_connected:
                async with self.lock:
                    try:
                        await self._publish(b"", "close")
                        await self.connection.flush(timeout=1)
                    except Exception:
                        pass
            self._fail()
        if self.connection is not None:
            await self.connection.close()
