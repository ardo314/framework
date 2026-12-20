"""Inline invocation and stateless bounded dispatch over the common duplex protocol."""

from __future__ import annotations

import asyncio
from dataclasses import dataclass, field
import inspect
from typing import TYPE_CHECKING, Self, Sequence

from . import _cbor as cbor
from .errors import BusyError, ClosedError, ProtocolError, RemoteError, ValueError
from .values import CallValueCodec, Entity
from .world import PluginState, World, _lifecycle

if TYPE_CHECKING:
    from .streams import StreamScope
    from .events import EventSource


def _consume(future):
    if not future.cancelled():
        future.exception()


class _StreamUnsupported(ValueError):
    pass


def methods(schemas, concrete):
    pending = [concrete]
    seen = set()
    result = {}
    work = 0
    while pending:
        current = pending.pop()
        if current in seen:
            continue
        seen.add(current)
        declaration = schemas._declaration(current)
        for member in declaration["members"]:
            work += 1
            if work > 32768:
                raise ValueError("callable schema work limit")
            if member["kind"] == "function":
                result.setdefault(member["name"], member)
        pending.extend(declaration["implements"])
        if len(pending) + len(seen) > 32768:
            raise ValueError("callable inheritance work limit")
    return result


def _inline(schemas, roots, *, allow_streams=False):
    streaming = False
    pending = list(roots)
    seen = set()
    work = 0
    while pending:
        ty = pending.pop()
        work += 1
        if work + len(pending) > 32768:
            raise ValueError("call value schema work limit")
        kind, value = ty["kind"], ty.get("value")
        if kind == "stream":
            if not allow_streams:
                raise _StreamUnsupported("ordinary values/events cannot contain live streams")
            streaming = True
            pending.append(value)
        if kind == "named" and value not in seen:
            seen.add(value)
            pending.append(schemas._definition(value))
        elif kind in ("alias", "option", "list"):
            pending.append(value)
        elif kind == "tuple":
            pending.extend(value)
        elif kind == "result":
            pending.extend(v for v in value.values() if v is not None)
        elif kind == "record":
            pending.extend(f["value"] for f in ty["fields"])
        elif kind == "variant":
            pending.extend(c["payload"] for c in ty["cases"] if c["payload"] is not None)

    return streaming


def signature(world, concrete, method):
    try:
        member = methods(world.schemas, concrete)[method]
    except (KeyError, TypeError) as error:
        raise ValueError("unknown concrete method") from error
    parameters = {"kind": "tuple", "value": [p["value"] for p in member["parameters"]]}
    result = member["result"] if member["result"] is not None else {"kind": "tuple", "value": []}
    _inline(world.schemas, [parameters, result], allow_streams=True)
    return parameters, result


class Cancellation:
    def __init__(self):
        self._event = asyncio.Event()
        self.reason: str | None = None

    def _cancel(self, reason: str) -> None:
        if self.reason is None:
            self.reason = reason
            self._event.set()

    async def cancelled(self) -> str:
        await self._event.wait()
        assert self.reason is not None
        return self.reason


@dataclass(frozen=True)
class CallContext:
    world: World
    entity: Entity | None
    concrete: str
    cancellation: Cancellation
    timeout_ms: int
    streams: StreamScope | None = None


@dataclass(frozen=True)
class BehaviourContext(CallContext):
    entity: Entity


@dataclass(frozen=True)
class ServiceContext(CallContext):
    entity: None


@dataclass(frozen=True)
class StreamingBehaviourContext(BehaviourContext):
    streams: StreamScope = field()


@dataclass(frozen=True)
class StreamingServiceContext(ServiceContext):
    streams: StreamScope = field()


class Call:
    def __init__(self, callable, request_id, future, result, stream_state=None):
        self.callable = callable
        self.id = request_id
        self._future = future
        self._result = result
        self._withdrawn = False
        self._stream_state = stream_state
        future.add_done_callback(_consume)

    async def __aenter__(self) -> Self:
        return self

    async def __aexit__(self, *_: object) -> None:
        if not self._future.done() or (self._stream_state is not None and self._stream_state.scope is not None
                                       and self._stream_state.scope.reason is None
                                       and self._stream_state.scope._unfinished()):
            await self.cancel()

    def __del__(self):
        if not self._future.done() and not self._withdrawn:
            self.callable.world._client._execution.enqueue(21, self.callable.world, [self.id])

    async def cancel(self) -> bool:
        if self._withdrawn or (self._future.done() and self._stream_state is None):
            return False
        self._withdrawn = True
        return cbor.boolean(await self.callable.world._client._execution.control(21, self.callable.world, [self.id]))

    async def streams(self) -> StreamScope | None:
        if self._stream_state is None:
            return None
        state = self._stream_state
        try:
            while state.scope is None:
                if self._future.done():
                    self._future.result()  # Preserve an explicit admission error.
                    raise ProtocolError("streaming call ended before scope admission")
                state.changed.clear()
                changed = asyncio.create_task(state.changed.wait())
                try:
                    done, _ = await asyncio.wait((changed, self._future),
                        timeout=self.callable.world._client._config.request_timeout,
                        return_when=asyncio.FIRST_COMPLETED)
                    if not done:
                        raise TimeoutError("stream admission wait timed out")
                finally:
                    changed.cancel()
                    await asyncio.gather(changed, return_exceptions=True)
            return state.scope
        except (asyncio.CancelledError, TimeoutError):
            self._withdrawn = True
            self.callable.world._client._execution.enqueue(21, self.callable.world, [self.id])
            raise

    async def wait(self) -> object:
        client = self.callable.world._client
        try:
            done, _ = await asyncio.wait((self._future,), timeout=client._config.request_timeout)
            if not done:
                raise TimeoutError("local invocation wait timed out")
            reply = self._future.result()
        except (asyncio.CancelledError, TimeoutError):
            self._withdrawn = True
            client._execution.enqueue(21, self.callable.world, [self.id])
            raise
        if self._stream_state is not None:
            return self._stream_state.value
        (payload,) = cbor.array(reply, 1)
        return CallValueCodec(self.callable.world.schemas, self.callable.world._scope,
                              client._call_limits).decode(self._result, cbor.binary(payload)).value


class Callable:
    def __init__(self, world: World, concrete: str, entity: Entity | None = None):
        world._client._check()
        kind = world.schemas._declaration(concrete)["kind"]
        if kind not in ("behaviour", "service") or (kind == "behaviour") != (entity is not None):
            raise ValueError("calls require a concrete behaviour entity or service singleton")
        if entity is not None:
            world._entity(entity)
        self.world, self.concrete, self.entity = world, concrete, entity
        self.target = 0 if kind == "behaviour" else 1

    def event(self, name: str, *, contract: str | None = None) -> EventSource[object]:
        from .events import EventSource
        return EventSource(self, name, contract)

    async def start(self, method: str, arguments: Sequence[object] = (), *, timeout_ms: int = 30000) -> Call:
        if type(timeout_ms) is not int or not 0 < timeout_ms < 1 << 32:
            raise ValueError("deadline must be a positive u32 number of milliseconds")
        parameters, result = signature(self.world, self.concrete, method)
        streaming = _inline(self.world.schemas, [parameters, result], allow_streams=True)
        client = self.world._client
        codec = CallValueCodec(self.world.schemas, self.world._scope, client._call_limits,
                               max_streams=client._config.streams_per_call)
        payload, declarations = codec.encode_declared(parameters, arguments)
        state = client._streams.prepare(self.world, result, declarations) if streaming else None
        body = [self.target, [] if self.entity is None else [self.world._entity(self.entity)], self.concrete,
                self.world.schemas.fingerprint(self.concrete), method, payload, timeout_ms]
        client = self.world._client
        request_id, future = await client._start_request(self.world._scope.world, 20, body,
            on_start=None if state is None else lambda identity: client._streams.install(identity, state))
        return Call(self, request_id, future, result, state)

    async def call(self, method: str, arguments: Sequence[object] = (), *, timeout_ms: int = 30000) -> object:
        call = await self.start(method, arguments, timeout_ms=timeout_ms)
        return await call.wait()


class Registration:
    def __init__(self, world: World, concrete: str) -> None:
        self.world, self.concrete = world, concrete
        self.active = True
        self.status = None

    async def __aenter__(self) -> Self:
        return self

    async def __aexit__(self, *_: object) -> None:
        await self.unregister()

    def __del__(self):
        if self.active:
            self.active = False
            self.world._client._execution.enqueue(15, self.world, [self.concrete])

    async def unregister(self) -> None:
        if not self.active:
            return
        self.active = False
        if self.world._client._closed:
            return  # Connection teardown already releases all its registrations.
        try:
            reply = await self.world._client._execution.control(15, self.world, [self.concrete])
            self.status = _lifecycle(self.world._scope, reply)
        except BaseException:
            await self.world._client.close()
            raise


class Execution:
    def __init__(self, client):
        self.client = client
        self.entries = {}
        self.incoming = {}
        self.last_dispatch = 0
        self.preparing = {}
        self.lifecycle = {}
        self.controls = asyncio.Queue(client._config.max_pending + client._config.max_registrations)
        self.worker = None

    def observe(self, world, status):
        old = self.lifecycle.get(world)
        if old is None or status.generation > old.generation:
            self.lifecycle[world] = status
        elif status.generation == old.generation and status.state != old.state:
            raise ProtocolError("conflicting lifecycle generation")

    def disconnected(self):
        for context, _ in self.incoming.values():
            context.cancellation._cancel("transport_disconnected")
        if self.worker is not None and self.worker is not asyncio.current_task():
            self.worker.cancel()
        while not self.controls.empty():
            _, _, _, future = self.controls.get_nowait()
            if not future.done():
                future.set_exception(ClosedError("control connection ended"))

    def enqueue(self, operation, world, body):
        if self.client._closed:
            return None
        try:
            loop = asyncio.get_running_loop()
        except RuntimeError:
            return None  # Async context managers provide deterministic teardown.
        future = loop.create_future()
        future.add_done_callback(_consume)
        try:
            self.controls.put_nowait((operation, world, body, future))
        except asyncio.QueueFull:
            self.client._abort(BusyError("execution control queue overflow"))
            future.set_exception(BusyError("execution control queue overflow"))
            return future
        if self.worker is None or self.worker.done():
            self.worker = asyncio.create_task(self._controls(), name="framework-controls")
            self.worker.add_done_callback(_consume)
        return future

    async def control(self, operation, world, body):
        self.client._check()
        future = self.enqueue(operation, world, body)
        await asyncio.wait((future,))
        return future.result()

    async def _controls(self):
        while not self.controls.empty() and not self.client._closed:
            operation, world, body, future = self.controls.get_nowait()
            try:
                if operation == 22:
                    await self._response(world, body[0], 2, ["cancelled", body[1]])
                    if not future.done():
                        future.set_result([])
                    continue
                reply = await self.client._request(world._scope.world, operation, body, control=True)
                if operation == 15:
                    self.observe(world._scope.world, _lifecycle(world._scope, reply))
                elif 28 <= operation <= 32:
                    cbor.array(reply, 0)
                else:
                    cbor.boolean(reply)
                if not future.done():
                    future.set_result(reply)
            except RemoteError as error:
                if 28 <= operation <= 32 and error.code == "stream_ended":
                    if not future.done():
                        future.set_exception(error)
                    continue
                if not future.done():
                    future.set_exception(ClosedError("execution control failed"))
                self.client._abort(ClosedError("execution control failed"))
                return
            except BaseException:
                if not future.done():
                    future.set_exception(ClosedError("execution control failed"))
                self.client._abort(ClosedError("execution control failed"))
                return

    async def register(self, world, concrete, handler):
        self.client._check()
        if world.schemas._declaration(concrete)["kind"] not in ("behaviour", "service", "system"):
            raise ValueError("registration requires a concrete executable")
        if not callable(handler):
            raise ValueError("expected an async stateless handler")
        key = (world._scope.world, concrete)
        if key in self.entries:
            raise ValueError("handler replacement requires a fresh connection")
        if len(self.entries) >= self.client._config.max_registrations:
            raise BusyError("registration table limit")
        self.entries[key] = (world, handler)
        registration = Registration(world, concrete)
        try:
            reply = await world._request(34, [concrete, world.schemas.fingerprint(concrete)])
            registration.status = _lifecycle(world._scope, reply)
            self.observe(world._scope.world, registration.status)
            return registration
        except BaseException:
            registration.active = False
            # Cancellation/invalid replies may follow committed ownership. Closing
            # the connection is the unambiguous bounded cleanup for that case.
            await self.client.close()
            raise

    def cancel_dispatch(self, world, body):
        dispatch_id, reason = cbor.array(body, 2)
        cbor.uint(dispatch_id)
        cbor.text(reason)
        if dispatch_id == 0 or dispatch_id > self.last_dispatch:
            raise ProtocolError("unknown cancellation dispatch ID")
        entry = self.incoming.get(dispatch_id)
        if entry is not None:
            context, _ = entry
            if context.world._scope.world != world:
                raise ProtocolError("cancellation world mismatch")
            context.cancellation._cancel(reason)
        elif dispatch_id in self.preparing:
            prepared_world, previous = self.preparing[dispatch_id]
            if prepared_world != world:
                raise ProtocolError("preparing cancellation world mismatch")
            if previous is None:
                self.preparing[dispatch_id] = (world, reason)
        else:
            self.enqueue(22, world, [dispatch_id, reason])

    def reserve_dispatch(self, dispatch_id, world):
        if 3 not in self.client.capabilities or not 0 < cbor.uint(dispatch_id) > self.last_dispatch:
            raise ProtocolError("invalid dispatch identity or capability")
        self.last_dispatch = dispatch_id
        if len(self.incoming) + len(self.preparing) >= self.client._config.max_incoming:
            raise ProtocolError("incoming dispatch capacity exceeded")
        self.preparing[dispatch_id] = (world, None)

    def dispatch(self, dispatch_id, world_id, body, *, reserved=False):
        if not reserved:
            self.reserve_dispatch(dispatch_id, world_id)
        prepared_world, cancellation = self.preparing.pop(dispatch_id)
        if prepared_world != world_id:
            raise ProtocolError("preparing dispatch world mismatch")
        target, selected, concrete, fingerprint, method, payload, timeout = cbor.array(body, 7)
        cbor.uint(target, 8)
        cbor.array(selected)
        cbor.text(concrete)
        cbor.text(fingerprint)
        cbor.text(method)
        cbor.binary(payload)
        if target not in (0, 1) or len(selected) != (1 if target == 0 else 0) or cbor.uint(timeout, 32) == 0:
            raise ProtocolError("invalid dispatch target/deadline")
        if selected:
            cbor.uint(selected[0])
            if selected[0] == 0:
                raise ProtocolError("invalid dispatch entity")
        entry = self.entries.get((world_id, concrete))
        if entry is None:
            raise ProtocolError("dispatch has no immutable handler")
        world, handler = entry
        expected = "behaviour" if target == 0 else "service"
        if world.schemas._declaration(concrete)["kind"] != expected or world.schemas.fingerprint(concrete) != fingerprint:
            raise ProtocolError("dispatch contract mismatch")
        scope = self.client._streams.scopes.get((dispatch_id, 1))
        if scope is not None:
            if scope.world_id != world_id:
                raise ProtocolError("dispatch stream world mismatch")
            scope.world = world
            scope._changed.set()
        context = CallContext(world, None if not selected else world.entity(selected[0]), concrete, Cancellation(), timeout, scope)
        if cancellation is not None:
            context.cancellation._cancel(cancellation)
        task = asyncio.create_task(self._run(dispatch_id, context, method, payload, handler), name="framework-handler")
        self.incoming[dispatch_id] = (context, task)
        task.add_done_callback(_consume)

    async def _run(self, dispatch_id, context, method, payload, handler):
        world = context.world
        try:
            try:
                parameters, result = signature(world, context.concrete, method)
                codec = CallValueCodec(world.schemas, world._scope, self.client._call_limits,
                                       max_streams=self.client._config.streams_per_call)
                decoded = codec.decode(parameters, payload)
                if context.streams is not None:
                    context.streams._declare(0, decoded.streams)
                elif _inline(world.schemas, [parameters, result], allow_streams=True):
                    raise ProtocolError("streaming dispatch has no scope")
                arguments = decoded.value
                pending = handler(context, method, arguments)
                if not inspect.isawaitable(pending):
                    raise ValueError("implementation must return an awaitable")
                value = await pending
                encoded, declarations = codec.encode_declared(result, value)
                if context.streams is not None:
                    context.streams._declare(1, declarations)
                kind, body = 1, [encoded]
            except asyncio.CancelledError:
                context.cancellation._cancel("implementation_cancelled")
                kind, body = 2, ["implementation_error", "implementation cancelled"]
            except Exception:
                # Do not expose arbitrary exception strings, arguments or secrets.
                kind, body = 2, ["implementation_error", "implementation failed"]
            await self._response(world._scope.world, dispatch_id, kind, body)
        except Exception:
            if not self.client._closed:
                self.client._abort(ClosedError("dispatch completion transport failed"))
        finally:
            self.incoming.pop(dispatch_id, None)

    async def _response(self, world_id, dispatch_id, kind, body):
        if self.client._http is not None and kind == 1:
            async with self.client._http.prepare(world_id, 22, kind, body) as (operation, encoded):
                await self._send_response(world_id, dispatch_id, kind, operation, encoded)
            return
        await self._send_response(world_id, dispatch_id, kind, 22, cbor.encode(body, self.client._limits))

    async def _send_response(self, world_id, dispatch_id, kind, operation, encoded):
        async with self.client._send_lock:
            self.client._check()
            data = cbor.encode([1, kind, dispatch_id, [world_id], operation, encoded], self.client._limits)
            async with asyncio.timeout(self.client._config.request_timeout):
                await self.client._socket.send(data)
