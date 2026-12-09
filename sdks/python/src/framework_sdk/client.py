"""One independent reader, bounded correlation and no request replay."""

import asyncio
from dataclasses import dataclass, field
from enum import IntEnum
from typing import Generic, TypeVar

from websockets.asyncio.client import connect

from . import _cbor as cbor
from .errors import BusyError, ClosedError, ProtocolError, RemoteError, ValueError
from .schema import Schemas
from .values import Entity, Scope, ValueCodec

PROFILE = "framework-value-cbor-v1"
T = TypeVar("T")


class Capability(IntEnum):
    READ = 0
    WRITE = 1
    INSTALL_SCHEMA = 2
    EXECUTE = 3
    LIFECYCLE = 4
    INVOKE = 5


@dataclass(frozen=True)
class Config:
    max_message_bytes: int = 1024 * 1024
    max_pending: int = 32
    notification_capacity: int = 32
    request_timeout: float = 10.0

    def __post_init__(self):
        if (any(type(x) is not int or x <= 0 for x in
                (self.max_message_bytes, self.max_pending, self.notification_capacity))
                or not 0 < self.request_timeout <= 3600):
            raise ValueError("invalid client bounds")


@dataclass(frozen=True)
class Notification:
    world: int
    operation: int
    body: object = field(repr=False)


@dataclass(frozen=True)
class Revision:
    scope: Scope
    entity: int
    type_id: str
    token: bytes = field(repr=False)


@dataclass(frozen=True)
class Component(Generic[T]):
    value: T | None  # None means absent.
    revision: Revision


class Client:
    def __init__(self, socket, config):
        self._socket = socket
        self._config = config
        self._limits = cbor.Limits(max_bytes=config.max_message_bytes)
        self._pending_limit = config.max_pending
        self._pending = {}
        self._send_lock = asyncio.Lock()
        self._notifications = asyncio.Queue(config.notification_capacity)
        self._next_id = 1
        self._closed = False
        self.failure = None
        self._handshake_ready = asyncio.Event()
        self._scopes = {}
        self._reader = asyncio.create_task(self._read(), name="framework-reader")

    @classmethod
    async def connect(cls, url, token, capabilities=(Capability.READ, Capability.WRITE), *, config=Config()):
        """Authenticate once. Reconnection means creating a fresh Client explicitly."""
        if (type(token) is not str or not 32 <= len(token) <= 512
                or any(not 33 <= ord(c) <= 126 for c in token)):
            raise ValueError("credential must contain 32..512 non-whitespace ASCII bytes")
        caps = bytes(sorted({Capability(c) for c in capabilities}))
        socket = await connect(url, max_size=config.max_message_bytes, max_queue=16,
                               compression=None, open_timeout=config.request_timeout,
                               close_timeout=2, proxy=None)
        client = cls(socket, config)
        try:
            reply = cbor.array(await client._request(None, 0, [token, [1], [PROFILE], caps]), 6)
            session, granted, worlds, max_bytes, max_pending, profile = reply
            if len(cbor.binary(session)) != 24 or cbor.text(profile) != PROFILE:
                raise ProtocolError("invalid Hello negotiation")
            cbor.binary(granted)
            if len(set(granted)) != len(granted) or not set(granted) <= set(caps):
                raise ProtocolError("invalid negotiated capabilities")
            cbor.array(worlds)
            if any(cbor.uint(w) == 0 for w in worlds) or len(set(worlds)) != len(worlds):
                raise ProtocolError("invalid authorized worlds")
            if cbor.uint(max_bytes, 32) == 0 or cbor.uint(max_pending, 16) == 0:
                raise ProtocolError("invalid negotiated limits")
            client._limits = cbor.Limits(max_bytes=min(max_bytes, config.max_message_bytes))
            client._pending_limit = min(max_pending, config.max_pending)
            client.capabilities = frozenset(Capability(c) for c in granted)
            client.worlds = tuple(worlds)
            client._handshake_ready.set()
            return client
        except BaseException:
            await client.close()
            raise

    async def __aenter__(self):
        self._check()
        return self

    async def __aexit__(self, *_):
        await self.close()

    def _check(self):
        if self._closed:
            raise ClosedError("connection closed; reconnect explicitly with fresh handles")

    def _fail(self, reason=None):
        if reason is not None and self.failure is None:
            # Do not expose a reader's live traceback to another task. Consumers
            # may clear exception frames (e.g. unittest on Python 3.11), which
            # would otherwise close this still-running coroutine during cleanup.
            self.failure = type(reason)(str(reason))
        self._closed = True
        for _, _, future in self._pending.values():
            if not future.done():
                error = (type(self.failure)(str(self.failure)) if self.failure is not None
                         else ClosedError("connection ended; operation outcome may be unknown"))
                future.set_exception(error)
        self._pending.clear()
        # A terminal sentinel wakes notification consumers, including after overflow.
        if self._notifications.full():
            self._notifications.get_nowait()
        self._notifications.put_nowait(None)

    async def close(self):
        if not self._closed:
            self._fail()
        await self._socket.close()
        if self._reader is not asyncio.current_task():
            self._reader.cancel()
            try:
                await self._reader
            except asyncio.CancelledError:
                pass

    async def next_notification(self):
        """Read bounded lifecycle notifications; overflow terminates the connection."""
        self._check()
        value = await self._notifications.get()
        if value is None:
            # Keep the terminal observable to all concurrent consumers.
            self._notifications.put_nowait(None)
            raise ClosedError("notification connection ended; refresh state after reconnect")
        return value

    async def _request(self, world, operation, body):
        self._check()
        encoded_body = cbor.encode(body, self._limits)
        async with self._send_lock:
            self._check()
            if len(self._pending) >= self._pending_limit:
                raise BusyError("pending request limit")
            request_id = self._next_id
            data = cbor.encode([1, 0, cbor.uint(request_id), [] if world is None else [world],
                                operation, encoded_body], self._limits)
            self._next_id += 1
            future = asyncio.get_running_loop().create_future()
            self._pending[request_id] = (world, operation, future)
            try:
                async with asyncio.timeout(self._config.request_timeout):
                    await self._socket.send(data)
            except BaseException:
                future.cancel()
                await self.close()
                raise
        try:
            async with asyncio.timeout(self._config.request_timeout):
                return await future
        finally:
            # A cancelled/timeout request stays admitted until its reply or teardown.
            # This bounds abandoned work and avoids replaying uncertain mutations.
            if not future.done():
                future.cancel()

    async def _read(self):
        try:
            async for data in self._socket:
                version, kind, request_id, option, operation, body = cbor.array(
                    cbor.decode(data, self._limits), 6)
                if cbor.uint(version, 16) != 1:
                    raise ProtocolError("unsupported envelope version")
                cbor.uint(kind, 8)
                cbor.uint(request_id)
                cbor.uint(operation, 16)
                cbor.array(option)
                if len(option) > 1:
                    raise ProtocolError("invalid world option")
                world = None if not option else cbor.uint(option[0])
                decoded = cbor.decode(cbor.binary(body), self._limits)
                if kind == 3:
                    if request_id != 0 or world not in getattr(self, "worlds", ()):
                        raise ProtocolError("invalid notification context")
                    # This slice consumes lifecycle notifications only.
                    if operation != 100:
                        raise ProtocolError("unsupported notification")
                    state, generation = cbor.array(decoded, 2)
                    if cbor.uint(state, 8) > 2:
                        raise ProtocolError("invalid lifecycle state")
                    cbor.uint(generation)
                    self._notifications.put_nowait(Notification(world, operation, tuple(decoded)))
                    continue
                if kind not in (1, 2) or request_id not in self._pending:
                    raise ProtocolError("unsolicited reply or unsupported server request")
                expected_world, expected_operation, future = self._pending[request_id]
                if (world, operation) != (expected_world, expected_operation):
                    raise ProtocolError("reply correlation mismatch")
                if kind == 2:
                    code, message = cbor.array(decoded, 2)
                    error = RemoteError(cbor.text(code), cbor.text(message))
                self._pending.pop(request_id)
                if not future.done():
                    if kind == 2:
                        future.set_exception(error)
                    else:
                        future.set_result(decoded)
                if operation == 0 and kind == 1:
                    await self._handshake_ready.wait()
        except ProtocolError as error:
            self._fail(error)
        except asyncio.QueueFull:
            self._fail(ClosedError("notification queue overflow; refresh state after reconnect"))
        except asyncio.CancelledError:
            self._fail()
        except Exception:
            self._fail(ClosedError("socket reader ended; operation outcome may be unknown"))
        finally:
            self._fail()
            await self._socket.close()

    async def world(self, handle):
        self._check()
        if type(handle) is not int or handle not in self.worlds:
            raise ValueError("world is not authorized by this connection")
        scope = self._scopes.setdefault(handle, Scope(handle))
        schemas = Schemas(await self._request(handle, 2, []))
        return World(self, scope, schemas)

    def world_with_schemas(self, handle, schemas: Schemas):
        """Use explicit generated contracts without requiring Read permission."""
        self._check()
        if type(handle) is not int or handle not in self.worlds or type(schemas) is not Schemas:
            raise ValueError("invalid authorized world or local schema contracts")
        scope = self._scopes.setdefault(handle, Scope(handle))
        return World(self, scope, schemas)


class World:
    def __init__(self, client, scope, schemas):
        self._client = client
        self._scope = scope
        self.schemas = schemas
        self.codec = ValueCodec(schemas, scope, client._limits)

    def entity(self, local_id):
        self._client._check()
        return Entity(self._scope, local_id)

    def _entity(self, entity):
        self._client._check()
        if type(entity) is not Entity or entity.scope is not self._scope:
            raise ValueError("entity belongs to a different world or connection")
        return entity.id

    async def create_entity(self):
        return self.entity(cbor.uint(await self._client._request(self._scope.world, 4, [])))

    async def delete_entity(self, entity):
        cbor.array(await self._client._request(self._scope.world, 5, [self._entity(entity)]), 0)

    def _address(self, entity, type_id):
        local_id = self._entity(entity)
        self.schemas._component(type_id)
        return [local_id, type_id, self.schemas.fingerprint(type_id)]

    def _expected(self, revision, entity, type_id):
        if revision is None:
            return []
        if (type(revision) is not Revision or revision.scope is not self._scope
                or revision.entity != entity.id or revision.type_id != type_id):
            raise ValueError("revision belongs to a different component or connection")
        return [revision.token]

    async def get_component(self, entity, type_id):
        address = self._address(entity, type_id)
        value, token = cbor.array(await self._client._request(self._scope.world, 6, address), 2)
        cbor.array(value)
        if len(value) > 1:
            raise ProtocolError("invalid component option")
        revision = Revision(self._scope, entity.id, type_id, cbor.binary(token))
        decoded = None if not value else self.codec.decode_component(type_id, cbor.binary(value[0]))
        return Component(decoded, revision)

    async def set_component(self, entity, type_id, value, *, expected=None):
        address = self._address(entity, type_id)
        body = address + [self.codec.encode_component(type_id, value), self._expected(expected, entity, type_id)]
        cbor.array(await self._client._request(self._scope.world, 7, body), 0)

    async def remove_component(self, entity, type_id, *, expected=None):
        body = self._address(entity, type_id) + [self._expected(expected, entity, type_id)]
        changed = await self._client._request(self._scope.world, 8, body)
        if type(changed) is not bool:
            raise ProtocolError("invalid removal reply")
        return changed
