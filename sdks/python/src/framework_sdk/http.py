"""Bounded session-authenticated HTTP I/O; no redirects, retries or replay."""

import asyncio
from contextlib import asynccontextmanager
import hashlib
import secrets
from urllib.parse import urlsplit

import httpx

from . import _cbor as cbor
from .errors import BusyError, HttpError, ProtocolError, ValueError

PROFILE = "framework-value-cbor-v1+http-v1"
BULK = 0x8000
CHUNK = 65536


def digest_header(headers):
    value = headers.get("x-framework-sha256", "")
    if len(value) != 64 or any(c not in "0123456789abcdef" for c in value):
        raise ProtocolError("invalid HTTP digest")
    return value


def length_header(headers):
    value = headers.get("content-length", "")
    if not value.isascii() or not value.isdecimal() or len(value) > 20:
        raise ProtocolError("invalid HTTP content length")
    return int(value)


class Http:
    def __init__(self, client, url, session):
        parsed = urlsplit(url)
        if parsed.scheme not in ("ws", "wss", "http", "https") or parsed.username or parsed.password or not parsed.hostname:
            raise ValueError("HTTP transfers require a ws/wss authority without user information")
        self.client = client
        self.base = ("https" if parsed.scheme in ("wss", "https") else "http") + "://" + parsed.netloc
        self._session = session.hex()
        self._transport = None
        self.active = {}

    @property
    def transport(self):
        if self._transport is None:
            self._transport = httpx.AsyncClient(
                trust_env=False, follow_redirects=False, timeout=self.client._config.request_timeout,
                limits=httpx.Limits(max_connections=self.client._config.max_transfers, max_keepalive_connections=0),
                headers={"x-framework-session": self._session, "accept-encoding": "identity"})
        return self._transport

    @asynccontextmanager
    async def slot(self):
        self.client._check()
        task = asyncio.current_task()
        if sum(self.active.values()) >= self.client._config.max_transfers:
            raise BusyError("HTTP transfer capacity exceeded")
        self.active[task] = self.active.get(task, 0) + 1
        try:
            async with asyncio.timeout(self.client._config.request_timeout):
                yield
        except httpx.HTTPError:
            raise HttpError(0, "HTTP transport failed; outcome may be unknown") from None
        finally:
            if self.active[task] == 1:
                self.active.pop(task)
            else:
                self.active[task] -= 1

    def disconnected(self):
        for task in tuple(self.active):
            if task is not asyncio.current_task():
                task.cancel()

    async def close(self):
        self.disconnected()
        tasks = [t for t in self.active if t is not asyncio.current_task()]
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)
        if self._transport is not None:
            await self._transport.aclose()

    @asynccontextmanager
    async def response(self, method, path, status, *, headers=None, content=None):
        async with self.transport.stream(method, self.base + path, headers=headers, content=content) as response:
            if response.status_code != status:
                # Never expose credentials, paths or an untrusted response body.
                raise HttpError(response.status_code, "HTTP operation rejected")
            if response.headers.get("content-encoding", "identity") != "identity":
                raise ProtocolError("encoded HTTP response is unsupported")
            yield response

    async def read(self, response, size):
        if length_header(response.headers) != size:
            raise ProtocolError("HTTP length mismatch")
        output = bytearray()
        async for chunk in response.aiter_bytes(CHUNK):
            if len(chunk) > size - len(output):
                raise ProtocolError("HTTP body exceeds declared length")
            output.extend(chunk)
        if len(output) != size:
            raise ProtocolError("truncated HTTP body")
        return bytes(output)

    async def withdraw(self, token):
        try:
            async with asyncio.timeout(self.client._config.request_timeout):
                async with self.transport.stream("DELETE", self.base + "/v1/transfers/" + token.hex()):
                    pass
        except (httpx.HTTPError, TimeoutError):
            pass  # Server expiry bounds unreachable staging cleanup.

    @asynccontextmanager
    async def prepare(self, world, operation, kind, body):
        limits = self.client._call_limits if operation in (20, 22) else self.client._limits
        encoded = cbor.encode(body, limits)
        if operation not in (20, 22) or len(encoded) <= self.client._limits.max_bytes // 2:
            yield operation, encoded
            return
        token = secrets.token_bytes(24)
        committed = False
        async with self.slot():
            try:
                headers = {"content-length": str(len(encoded)),
                           "x-framework-sha256": hashlib.sha256(encoded).hexdigest(),
                           "x-framework-world": str(world), "x-framework-operation": str(operation),
                           "x-framework-kind": str(kind)}
                async with self.response("PUT", "/v1/transfers/" + token.hex(), 201,
                                         headers=headers, content=encoded):
                    pass
                yield operation | BULK, cbor.encode([token, len(encoded)])
                committed = True
            finally:
                if not committed and not self.client._closed:
                    await self.withdraw(token)

    def descriptor(self, descriptor):
        token, size = cbor.array(descriptor, 2)
        if len(cbor.binary(token)) != 24 or not 0 < cbor.uint(size) <= self.client._config.max_bulk_bytes:
            raise ProtocolError("invalid HTTP transfer descriptor")
        return token, size

    async def download(self, world, operation, kind, identity, descriptor):
        token, size = self.descriptor(descriptor)
        async with self.slot():
            headers = {"x-framework-world": str(world), "x-framework-operation": str(operation),
                       "x-framework-kind": str(kind), "x-framework-id": str(identity)}
            async with self.response("GET", "/v1/transfers/" + token.hex(), 200, headers=headers) as response:
                digest = digest_header(response.headers)
                data = await self.read(response, size)
            if hashlib.sha256(data).hexdigest() != digest:
                raise ProtocolError("HTTP transfer integrity mismatch")
            return cbor.decode(data, self.client._call_limits)
