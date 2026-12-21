"""One independent reader, bounded correlation and no request replay."""

import asyncio
from dataclasses import dataclass, field
from enum import IntEnum
from typing import Iterable, Self

from websockets.asyncio.client import connect

from . import _cbor as cbor
from .errors import BusyError, ClosedError, ProtocolError, RemoteError, ValueError
from .schema import Schemas
from .values import Scope
from .world import Component, LifecycleStatus, Revision, World, _lifecycle

PROFILE = "framework-value-cbor-v1"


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
    max_incoming: int = 64
    max_registrations: int = 64
    max_subscriptions: int = 16
    subscription_capacity: int = 32
    max_streams: int = 256
    max_stream_scopes: int = 128
    streams_per_call: int = 16
    stream_window: int = 8
    stream_pending: int = 8
    http_transfers: bool = True
    max_bulk_bytes: int = 64 * 1024 * 1024
    max_transfers: int = 8
    max_blob_bytes: int = 16 * 1024 * 1024 * 1024

    def __post_init__(self):
        if (any(type(x) is not int or x <= 0 for x in
                (self.max_message_bytes, self.max_pending, self.notification_capacity,
                 self.max_incoming, self.max_registrations, self.max_subscriptions, self.subscription_capacity,
                 self.max_streams, self.max_stream_scopes, self.streams_per_call, self.stream_window, self.stream_pending))
                or self.stream_window > 256 or not 0 < self.request_timeout <= 3600
                or type(self.http_transfers) is not bool
                or type(self.max_bulk_bytes) is not int or not self.max_message_bytes <= self.max_bulk_bytes <= 2 * 1024**3
                or type(self.max_transfers) is not int or not 1 <= self.max_transfers <= 256
                or type(self.max_blob_bytes) is not int or not 0 <= self.max_blob_bytes < 1 << 64):
            raise ValueError("invalid client bounds")


@dataclass(frozen=True)
class Notification:
    world: int
    operation: int
    body: object = field(repr=False)
    scope: Scope | None = field(default=None, repr=False)

    @property
    def lifecycle_status(self) -> LifecycleStatus:
        if self.operation != 100 or self.scope is None:
            raise ValueError("notification has no scoped lifecycle status")
        return _lifecycle(self.scope, list(self.body))


class Client:
    worlds: tuple[int, ...]
    capabilities: frozenset[Capability]

    def __init__(self, socket, config):
        self._socket = socket
        self._config = config
        self._limits = cbor.Limits(max_bytes=config.max_message_bytes)
        self._pending_limit = config.max_pending
        self._pending = {}
        self._control_pending = set()
        self._stream_pending = set()
        self._stream_slots = asyncio.Semaphore(config.stream_pending)
        self._send_lock = asyncio.Lock()
        self._notifications = asyncio.Queue(config.notification_capacity)
        self._next_id = 1
        self._closed = False
        self.failure = None
        self._handshake_ready = asyncio.Event()
        self._scopes = {}
        self._abort_task = None
        self._http = None
        self._call_limits = self._limits
        self._downloads = set()
        self._downloading = set()
        from .execution import Execution
        self._execution = Execution(self)
        from .plugin import AttachedPlugins
        self._plugins = AttachedPlugins(self)
        from .subscriptions import Subscriptions
        self._subscriptions = Subscriptions(self)
        from .streams import Streams
        self._streams = Streams(self)
        self._reader = asyncio.create_task(self._read(), name="framework-reader")

    @classmethod
    async def connect(cls, url: str, token: str, capabilities: Iterable[Capability] = (Capability.READ, Capability.WRITE), *, config: Config = Config()) -> Self:
        """Authenticate once. Reconnection means creating a fresh Client explicitly."""
        if (type(token) is not str or not 32 <= len(token) <= 512
                or any(not 33 <= ord(c) <= 126 for c in token)):
            raise ValueError("credential must contain 32..512 non-whitespace ASCII bytes")
        caps = bytes(sorted({Capability(c) for c in capabilities}))
        if url.startswith(("http://", "https://")):
            from ._nats import Socket
            socket = Socket(url, config)
        else:
            socket = await connect(url, max_size=config.max_message_bytes, max_queue=16,
                               compression=None, open_timeout=config.request_timeout,
                               close_timeout=2, proxy=None)
        client = cls(socket, config)
        try:
            from .http import Http, PROFILE as HTTP_PROFILE
            profiles = [PROFILE, HTTP_PROFILE] if config.http_transfers else [PROFILE]
            reply = cbor.array(await client._request(None, 0, [token, [1], profiles, caps]), 6)
            session, granted, worlds, max_bytes, max_pending, profile = reply
            if len(cbor.binary(session)) != 24 or cbor.text(profile) not in profiles:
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
            if profile == HTTP_PROFILE:
                client._http = Http(client, url, session)
                client._call_limits = cbor.Limits(max_bytes=config.max_bulk_bytes)
            else:
                client._call_limits = client._limits
            client.capabilities = frozenset(Capability(c) for c in granted)
            client.worlds = tuple(worlds)
            client._handshake_ready.set()
            return client
        except BaseException:
            await client.close()
            raise

    async def __aenter__(self) -> Self:
        self._check()
        return self

    async def __aexit__(self, *_: object) -> None:
        await self.close()

    def _check(self):
        if self._closed:
            raise ClosedError("connection closed; reconnect explicitly with fresh handles")

    def _fail(self, reason=None):
        newly_closed = not self._closed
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
        self._control_pending.clear()
        for _ in self._stream_pending:
            self._stream_slots.release()
        self._stream_pending.clear()
        self._execution.disconnected()
        self._subscriptions.disconnected()
        self._streams.disconnected()
        if newly_closed and self._http is not None:
            self._http.disconnected()
        for task in self._downloads if newly_closed else ():
            if task is not asyncio.current_task():
                task.cancel()
        # A terminal sentinel wakes notification consumers, including after overflow.
        if self._notifications.full():
            self._notifications.get_nowait()
        self._notifications.put_nowait(None)

    def _abort(self, reason):
        self._fail(reason)
        if self._abort_task is None:
            self._abort_task = asyncio.create_task(self.close(), name="framework-close")

    async def close(self) -> None:
        if not self._closed:
            self._fail()
        await self._socket.close()
        if self._reader is not asyncio.current_task():
            self._reader.cancel()
            try:
                await self._reader
            except asyncio.CancelledError:
                pass
        if self._http is not None:
            await self._http.close()
        tasks = [t for t in self._downloads if t is not asyncio.current_task()]
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)

    async def next_notification(self) -> Notification:
        """Read bounded lifecycle notifications; overflow terminates the connection."""
        self._check()
        value = await self._notifications.get()
        if value is None:
            # Keep the terminal observable to all concurrent consumers.
            self._notifications.put_nowait(None)
            raise ClosedError("notification connection ended; refresh state after reconnect")
        return value

    async def run(self, stop: asyncio.Event | None = None) -> None:
        """Serve implementations attached during imperative initialization."""
        await self._plugins.run(stop)

    async def _start_request(self, world, operation, body, *, control=False, on_start=None, stream=False):
        if not stream:
            return await self._admit_request(world, operation, body, control=control, on_start=on_start)
        await self._stream_slots.acquire()
        slot = [False]
        try:
            return await self._admit_request(world, operation, body, on_start=on_start, stream=True, slot=slot)
        except BaseException:
            if not slot[0]:
                self._stream_slots.release()
            raise

    async def _admit_request(self, world, operation, body, *, control=False, on_start=None, stream=False, slot=None):
        self._check()
        if self._http is not None and operation == 20:
            async with self._http.prepare(world, operation, 0, body) as (wire_operation, encoded_body):
                return await self._send_request(world, operation, wire_operation, encoded_body,
                    control=control, on_start=on_start, stream=stream, slot=slot)
        return await self._send_request(world, operation, operation, cbor.encode(body, self._limits),
            control=control, on_start=on_start, stream=stream, slot=slot, body=body)

    async def _send_request(self, world, operation, wire_operation, encoded_body, *,
                            control=False, on_start=None, stream=False, slot=None, body=None):
        async with self._send_lock:
            self._check()
            if not stream:
                # The serialized control worker owns one reserved slot. A delayed
                # control reply must not consume an otherwise free ordinary slot.
                ordinary = len(self._pending) - len(self._stream_pending) - len(self._control_pending)
                if (control and self._control_pending) or (not control and ordinary >= self._pending_limit):
                    raise BusyError("pending request limit")
            request_id = self._next_id
            data = cbor.encode([1, 0, cbor.uint(request_id), [] if world is None else [world],
                                wire_operation, encoded_body], self._limits)
            self._next_id += 1
            future = asyncio.get_running_loop().create_future()
            if on_start is not None:
                on_start(request_id)
            self._pending[request_id] = (world, operation, future)
            if control:
                self._control_pending.add(request_id)
            if stream:
                self._stream_pending.add(request_id)
                slot[0] = True
            self._subscriptions.request(world, operation, request_id, body)
            try:
                async with asyncio.timeout(self._config.request_timeout):
                    await self._socket.send(data)
            except BaseException:
                future.cancel()
                await self.close()
                raise
        return request_id, future

    def _release_request(self, request_id):
        entry = self._pending.pop(request_id, None)
        self._control_pending.discard(request_id)
        if request_id in self._stream_pending:
            self._stream_pending.remove(request_id)
            self._stream_slots.release()
        return entry

    async def _request(self, world, operation, body, *, control=False, stream=False):
        _, future = await self._start_request(world, operation, body, control=control, stream=stream)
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
                if operation & 0x8000:
                    self._download(world, operation & ~0x8000, kind, request_id, decoded)
                    continue
                if kind == 3:
                    if request_id != 0 or world not in getattr(self, "worlds", ()):
                        raise ProtocolError("invalid notification context")
                    if operation == 101:
                        self._execution.cancel_dispatch(world, decoded)
                        continue
                    if operation in (102, 103, 104, 105, 112):
                        self._subscriptions.notification(world, operation, decoded)
                        continue
                    if 106 <= operation <= 111:
                        self._streams.notification(world, operation, decoded)
                        continue
                    if operation != 100:
                        raise ProtocolError("unsupported notification")
                    state, generation = cbor.array(decoded, 2)
                    if cbor.uint(state, 8) > 2:
                        raise ProtocolError("invalid lifecycle state")
                    cbor.uint(generation)
                    scope = self._scopes.setdefault(world, Scope(world))
                    self._execution.observe(world, _lifecycle(scope, decoded))
                    self._notifications.put_nowait(Notification(world, operation, tuple(decoded), scope))
                    continue
                if kind == 0:
                    if operation != 22 or world not in self.worlds:
                        raise ProtocolError("unsupported server request")
                    self._execution.dispatch(request_id, world, decoded)
                    continue
                if (kind not in (1, 2) or request_id not in self._pending
                        or request_id in self._downloading):
                    raise ProtocolError("unsolicited reply or unsupported server request")
                expected_world, expected_operation, future = self._pending[request_id]
                if (world, operation) != (expected_world, expected_operation):
                    raise ProtocolError("reply correlation mismatch")
                if kind == 2:
                    code, message = cbor.array(decoded, 2)
                    error = RemoteError(cbor.text(code), cbor.text(message))
                self._subscriptions.reply(world, operation, request_id, decoded, kind == 2)
                self._streams.reply(world, operation, request_id, decoded, kind == 2)
                self._release_request(request_id)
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

    def _download(self, world, operation, kind, identity, descriptor):
        if (self._http is None or world not in self.worlds or identity == 0
                or (kind, operation) not in ((0, 22), (1, 20))
                or len(self._downloads) >= self._config.max_transfers):
            raise ProtocolError("invalid HTTP reference context or capacity")
        self._http.descriptor(descriptor)
        if kind == 0:
            self._execution.reserve_dispatch(identity, world)
        else:
            if (identity not in self._pending or identity in self._downloading
                    or self._pending[identity][:2] != (world, operation)):
                raise ProtocolError("HTTP reply correlation mismatch")
            self._downloading.add(identity)
        task = asyncio.create_task(self._finish_download(world, operation, kind, identity, descriptor),
                                   name="framework-http-download")
        self._downloads.add(task)
        task.add_done_callback(self._downloads.discard)

    async def _finish_download(self, world, operation, kind, identity, descriptor):
        try:
            decoded = await self._http.download(world, operation, kind, identity, descriptor)
            if kind == 0:
                self._execution.dispatch(identity, world, decoded, reserved=True)
            else:
                _, _, future = self._pending[identity]
                self._streams.reply(world, operation, identity, decoded, False)
                self._release_request(identity)
                if not future.done():
                    future.set_result(decoded)
        except asyncio.CancelledError:
            pass  # Connection teardown ends all correlated waits.
        except Exception as error:
            if kind == 0:
                self._execution.preparing.pop(identity, None)
                try:
                    await self._execution._response(world, identity, 2, ["transfer_failed", "HTTP dispatch download failed"])
                except Exception:
                    self._abort(ClosedError("dispatch download failed"))
            else:
                entry = self._release_request(identity)
                self._streams.reply(world, operation, identity, [], True)
                if entry is not None and not entry[2].done():
                    entry[2].set_exception(error)
        finally:
            self._downloading.discard(identity)

    async def world(self, handle: int) -> World:
        self._check()
        if type(handle) is not int or handle not in self.worlds:
            raise ValueError("world is not authorized by this connection")
        scope = self._scopes.setdefault(handle, Scope(handle))
        schemas = Schemas(await self._request(handle, 2, []))
        return World(self, scope, schemas)

    def world_with_schemas(self, handle: int, schemas: Schemas) -> World:
        """Use explicit generated contracts without requiring Read permission."""
        self._check()
        if type(handle) is not int or handle not in self.worlds or type(schemas) is not Schemas:
            raise ValueError("invalid authorized world or local schema contracts")
        scope = self._scopes.setdefault(handle, Scope(handle))
        return World(self, scope, schemas)
