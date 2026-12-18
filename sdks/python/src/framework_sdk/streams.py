"""Invocation-owned typed endpoints with bounded receiver credit and no replay."""

import asyncio
from collections import OrderedDict, deque
from dataclasses import replace
from typing import Generic, Self, TypeVar, overload

from . import _cbor as cbor
from .errors import BusyError, ClosedError, ProtocolError, RemoteError, StreamError, ValueError
from .values import CallValueCodec, StreamId

T = TypeVar('T')


def _consume(task):
    if not task.cancelled():
        task.exception()


def _id(value):
    if type(value) not in (int, StreamId) or not 0 < value < 1 << 64:
        raise ValueError('stream ID must be a nonzero u64')
    return int(value)


class _Endpoint:
    def __init__(self, scope, key, max_bytes, window):
        self.scope, self.key = scope, key
        self.max_bytes, self.window = max_bytes, window
        self.credit = self.granted = self.sequence = 0
        self.allowance = 0
        self.taken = self.eof = self.done = False
        self.packets = deque()
        self.changed = asyncio.Event()
        self.lock = asyncio.Lock()

    def check(self):
        if self.scope.reason is not None:
            raise StreamError(self.scope.reason)


class StreamScope:
    def __init__(self, hub, world_id, dispatch, role, world=None):
        self._hub, self.world_id, self.dispatch, self.role = hub, world_id, dispatch, role
        self.world = world
        self.reason = None
        self._terminal = asyncio.Event()
        self._changed = asyncio.Event()
        self._declarations = {}
        self._endpoints = {}
        self._bindings = None

    def _codec(self, max_bytes=None):
        if self.world is None:
            raise ValueError('stream scope has no schema context')
        limits = self.world._client._limits
        if max_bytes is not None:
            limits = replace(limits, max_bytes=min(limits.max_bytes, max_bytes))
        return CallValueCodec(self.world.schemas, self.world._scope, limits,
                              max_streams=self._hub.client._config.streams_per_call)

    def _declare(self, producer, declarations):
        keys = [(producer, d.id) for d in declarations]
        if (len(set(keys)) != len(keys) or any(k in self._declarations for k in keys)
                or len(self._declarations) + len(keys) > self._hub.client._config.streams_per_call):
            raise ValueError('duplicate/retired stream ID or invocation declaration limit')
        self._declarations.update((k, d.element) for k, d in zip(keys, declarations))
        self._changed.set()

    def _unfinished(self):
        return any(key not in self._endpoints or not self._endpoints[key].done
                   for key in self._declarations) or any(not e.done for e in self._endpoints.values())

    async def ended(self):
        await self._terminal.wait()
        return self.reason

    def _end(self, reason):
        if self.reason is None:
            self.reason = reason
            self._terminal.set()
            self._changed.set()
            for endpoint in self._endpoints.values():
                endpoint.packets.clear()
                endpoint.changed.set()

    async def _claim(self, identity, producer):
        identity = _id(identity)
        while True:
            if self.reason is not None:
                raise StreamError(self.reason)
            endpoint = self._endpoints.get((producer, identity))
            if endpoint is not None and (producer, identity) in self._declarations:
                if endpoint.taken:
                    raise ValueError('stream endpoint is already taken')
                endpoint.taken = True
                return endpoint
            self._changed.clear()
            await self._changed.wait()

    @overload
    async def sender(self, identity: StreamId[T]) -> 'StreamSender[T]': ...
    @overload
    async def sender(self, identity: int) -> 'StreamSender[object]': ...
    async def sender(self, identity: int) -> 'StreamSender[object]':
        return StreamSender(await self._claim(identity, self.role))

    @overload
    async def receiver(self, identity: StreamId[T]) -> 'StreamReceiver[T]': ...
    @overload
    async def receiver(self, identity: int) -> 'StreamReceiver[object]': ...
    async def receiver(self, identity: int) -> 'StreamReceiver[object]':
        return StreamReceiver(await self._claim(identity, 1 - self.role))

    def _withdraw(self, endpoint):
        if self.reason is None:
            self._hub.control(self, 32, endpoint.key)
            self._end('local_cancelled')

    async def cancel(self):
        if self.reason is not None:
            return
        endpoint = next((e for e in self._endpoints.values() if not e.done), None)
        if endpoint is not None:
            self._withdraw(endpoint)
        elif self.role == 0:
            self._hub.client._execution.enqueue(21, self.world, [self._request_id])
            self._end('local_cancelled')
        else:
            raise ValueError('callee scope has no open channel to cancel')

    async def _operation(self, operation, body):
        if self.reason is not None:
            raise StreamError(self.reason)
        request = asyncio.create_task(self._hub.client._request(self.world_id, operation, body, stream=True))
        terminal = asyncio.create_task(self._terminal.wait())
        try:
            await asyncio.wait((request, terminal), return_when=asyncio.FIRST_COMPLETED)
            if self.reason is not None and self.reason != 'completed':
                raise StreamError(self.reason)
            cbor.array(await request, 0)
        finally:
            for task in (request, terminal):
                if not task.done():
                    task.cancel()
            await asyncio.gather(request, terminal, return_exceptions=True)


class _EndpointHandle:
    def __init__(self, endpoint):
        self._endpoint = endpoint

    async def __aenter__(self) -> Self:
        self._endpoint.check()
        return self

    async def __aexit__(self, *_):
        if not self._endpoint.done:
            await self.cancel()

    def __del__(self):
        endpoint = self._endpoint
        if not endpoint.done:
            endpoint.scope._withdraw(endpoint)

    async def cancel(self):
        self._endpoint.scope._withdraw(self._endpoint)
        self._endpoint.done = True


class StreamSender(_EndpointHandle, Generic[T]):
    async def send(self, value: T) -> None:
        e = self._endpoint
        scope = e.scope
        e.check()
        if e.done:
            raise StreamError("channel_closed")
        # Local validation does not spend credit or introduce declarations.
        if scope._bindings is not None:
            value = scope._bindings._convert(value, False)
        encoded, declarations = scope._codec(e.max_bytes).encode_declared(scope._declarations[e.key[1:]], value)
        async with e.lock:
            e.check()
            if e.done:
                raise StreamError('channel_closed')
            while e.credit == 0:
                e.changed.clear()
                await e.changed.wait()
                e.check()
            e.credit -= 1
            try:
                sequence = cbor.uint(e.sequence + 1)
                scope._declare(scope.role, declarations)
                await scope._operation(29, [list(e.key), sequence, encoded])
                e.sequence = sequence
            except BaseException:
                scope._withdraw(e)  # Accepted credit/sequence cannot be refunded or retried.
                raise

    async def close(self) -> None:
        await self._finish(None)

    async def fail(self, reason: str) -> None:
        if type(reason) is not str:
            raise ValueError('stream failure must be text')
        try:
            valid = len(reason.encode('utf-8')) <= 256
        except UnicodeError as error:
            raise ValueError('invalid stream failure text') from error
        if not valid:
            raise ValueError('stream failure text exceeds 256 bytes')
        await self._finish(reason)

    async def _finish(self, reason):
        e = self._endpoint
        async with e.lock:
            e.check()
            if e.done:
                return
            try:
                await e.scope._operation(30, [list(e.key), cbor.uint(e.sequence + 1), [] if reason is None else [reason]])
                e.done = True
            except BaseException:
                e.scope._withdraw(e)
                raise


class StreamReceiver(_EndpointHandle, Generic[T]):
    def __aiter__(self) -> Self:
        return self

    async def __anext__(self) -> T:
        return await self.recv()

    async def recv(self) -> T:
        e = self._endpoint
        async with e.lock:
            if e.done:
                raise StopAsyncIteration
            e.check()
            # Waiting on a signal cannot consume a packet when cancelled.
            while not e.packets:
                e.changed.clear()
                await e.changed.wait()
                e.check()
            kind, payload = e.packets.popleft()
            if kind == 'end':
                e.done = True
                e.scope._hub.control(e.scope, 31, e.key)
                if payload is not None:
                    raise StreamError(payload)
                raise StopAsyncIteration
            try:
                decoded = e.scope._codec(e.max_bytes).decode(e.scope._declarations[e.key[1:]], payload)
                e.scope._declare(e.key[1], decoded.streams)
                value = decoded.value
                if e.scope._bindings is not None:
                    value = e.scope._bindings._convert(value, True)
            except BaseException:
                e.scope._withdraw(e)
                raise
            # No await between pulling a packet and scheduling replenishment.
            if not e.eof:
                e.allowance += 1
                e.scope._hub.control(e.scope, 28, e.key)
            return value


class _CallStreams:
    def __init__(self, world, result, declarations):
        self.world, self.result, self.declarations = world, result, declarations
        self.scope = None
        self.changed = asyncio.Event()
        self.value = None


class Streams:
    def __init__(self, client):
        self.client = client
        self.scopes = {}
        self.pending = {}
        self.controls = OrderedDict()
        self.worker = None

    def prepare(self, world, result, declarations):
        return _CallStreams(world, result, declarations)

    def install(self, request_id, state):
        self.pending[request_id] = state

    def reply(self, world, operation, request_id, body, failed):
        if operation != 20:
            return
        state = self.pending.pop(request_id, None)
        if state is None:
            return
        if not failed:
            if state.scope is None:
                raise ProtocolError('streaming reply has no admitted scope')
            (payload,) = cbor.array(body, 1)
            try:
                codec = CallValueCodec(state.world.schemas, state.world._scope, self.client._call_limits,
                                       max_streams=self.client._config.streams_per_call)
                decoded = codec.decode(state.result, cbor.binary(payload))
                state.scope._declare(1, decoded.streams)
                state.value = decoded.value
            except Exception as error:
                raise ProtocolError('invalid streaming result') from error
        state.changed.set()

    def notification(self, world_id, operation, body):
        if operation == 106:
            request, dispatch, role = cbor.array(body, 3)
            cbor.uint(request)
            if cbor.uint(dispatch) == 0 or cbor.uint(role, 8) > 1:
                raise ProtocolError('invalid stream scope identity')
            if ((dispatch, role) in self.scopes or len(self.scopes) >= self.client._config.max_stream_scopes):
                raise ProtocolError('duplicate scope or scope capacity exceeded')
            if role == 0:
                state = self.pending.get(request)
                if state is None or state.scope is not None or state.world._scope.world != world_id:
                    raise ProtocolError('stream scope correlation mismatch')
                scope = StreamScope(self, world_id, dispatch, role, state.world)
                scope._request_id = request
                scope._declare(0, state.declarations)
                state.scope = scope
                state.changed.set()
            else:
                if 3 not in self.client.capabilities or request != 0 or dispatch <= self.client._execution.last_dispatch:
                    raise ProtocolError('invalid callee scope admission')
                scope = StreamScope(self, world_id, dispatch, role)
            self.scopes[(dispatch, role)] = scope
            return
        if operation == 111:
            dispatch, role, reason = cbor.array(body, 3)
            cbor.uint(dispatch)
            cbor.uint(role, 8)
            cbor.text(reason)
            scope = self.scopes.pop((dispatch, role), None)
            if scope is None or scope.world_id != world_id:
                raise ProtocolError('unknown stream scope terminal')
            scope._end(reason)
            for key in list(self.controls):
                if key[0] is scope:
                    self.controls.pop(key)
            return
        cbor.array(body)
        if not body:
            raise ProtocolError('missing stream key')
        dispatch, producer, identity = cbor.array(body[0], 3)
        if cbor.uint(dispatch) == 0 or cbor.uint(identity) == 0 or cbor.uint(producer, 8) > 1:
            raise ProtocolError('invalid stream key')
        role = cbor.uint(body[1], 8) if operation == 107 and len(body) == 4 else (producer if operation == 108 else 1 - producer)
        scope = self.scopes.get((dispatch, role))
        if scope is None or scope.world_id != world_id:
            raise ProtocolError('stream world or scope mismatch')
        key = (dispatch, producer, identity)
        local = (producer, identity)
        if scope.reason is not None:
            return  # A locally cancelled scope awaits its authoritative terminal.
        if operation == 107:
            _, _, max_bytes, window = cbor.array(body, 4)
            count = sum(len(s._endpoints) for s in self.scopes.values())
            if (local in scope._endpoints or count >= self.client._config.max_streams
                    or len(scope._endpoints) >= self.client._config.streams_per_call):
                raise ProtocolError('duplicate endpoint or stream capacity exceeded')
            if (not 0 < cbor.uint(max_bytes, 32) <= self.client._limits.max_bytes // 2
                    or not 0 < cbor.uint(window, 16) <= 256):
                raise ProtocolError('invalid stream open limits')
            endpoint = _Endpoint(scope, key, max_bytes, window)
            scope._endpoints[local] = endpoint
            if role != producer:
                endpoint.allowance = min(window, self.client._config.stream_window)
                self.control(scope, 28, key, endpoint.allowance)
            scope._changed.set()
            return
        e = scope._endpoints.get(local)
        if e is None:
            raise ProtocolError('unknown stream endpoint')
        if operation == 108:
            _, total = cbor.array(body, 2)
            delta = cbor.uint(total) - e.granted
            if not 0 <= delta <= e.window or e.credit + delta > e.window:
                raise ProtocolError('invalid cumulative stream credit')
            e.granted, e.credit = total, e.credit + delta
        else:
            _, sequence, payload = cbor.array(body, 3)
            if e.eof or cbor.uint(sequence) != e.sequence + 1:
                raise ProtocolError('invalid stream sequence')
            e.sequence = sequence
            if operation == 109:
                payload = cbor.binary(payload)
                if len(payload) > e.max_bytes or e.allowance == 0:
                    raise ProtocolError('stream item exceeds credit or byte limit')
                e.allowance -= 1
                e.packets.append(('data', payload))
            elif operation == 110:
                cbor.array(payload)
                if len(payload) > 1 or (payload and len(cbor.text(payload[0]).encode('utf-8')) > 256):
                    raise ProtocolError('invalid stream failure')
                e.eof = True
                e.packets.append(('end', None if not payload else payload[0]))
            else:
                raise ProtocolError('unknown stream notification')
            if len(e.packets) > min(e.window, self.client._config.stream_window) + 1:
                raise ProtocolError('stream receive queue exceeded')
        e.changed.set()

    def control(self, scope, operation, key, count=1):
        if self.client._closed:
            return
        try:
            asyncio.get_running_loop()
        except RuntimeError:
            return
        token = (scope, operation, tuple(key))
        self.controls[token] = self.controls.get(token, 0) + count
        if len(self.controls) > self.client._config.max_streams * 3:
            self.client._abort(BusyError('stream control capacity exceeded'))
            return
        if self.worker is None or self.worker.done():
            self.worker = asyncio.create_task(self._controls(), name='framework-stream-controls')
            self.worker.add_done_callback(_consume)

    async def _controls(self):
        while self.controls and not self.client._closed:
            (scope, operation, key), count = self.controls.popitem(last=False)
            if scope.reason is not None and operation != 32:
                continue
            while scope.world is None and scope.reason is None:
                scope._changed.clear()
                await scope._changed.wait()
            if scope.world is None:
                continue
            body = [list(key), count] if operation == 28 else [list(key)]
            try:
                await self.client._execution.control(operation, scope.world, body)
            except RemoteError as error:
                if error.code != 'stream_ended':
                    self.client._abort(ClosedError('stream control failed'))
                    return
            except BaseException:
                if not self.client._closed:
                    self.client._abort(ClosedError('stream control failed'))
                return

    def disconnected(self):
        for scope in self.scopes.values():
            scope._end('transport_disconnected')
        for state in self.pending.values():
            state.changed.set()
        self.scopes.clear()
        self.pending.clear()
        self.controls.clear()
        if self.worker is not None and self.worker is not asyncio.current_task():
            self.worker.cancel()
