"""Generated concrete clients and named-value implementation adapters."""

from __future__ import annotations

import inspect
from typing import Awaitable, Callable, ClassVar, Generic, Self, TypeVar, cast

from .bindings import Bindings
from .world import World
from .errors import ValueError
from .execution import (BehaviourContext, Call, CallContext, Registration, ServiceContext,
                        StreamingBehaviourContext, StreamingServiceContext)
from .plugin import PluginBinding
from .streams import StreamScope
from .values import Entity

T = TypeVar("T")
HandlerMethod = Callable[..., Awaitable[object]]


class GeneratedCallable:
    TYPE_ID: str
    PACKAGE_FINGERPRINT: str
    _bindings: ClassVar[Bindings]

    def __init__(self, world: World, entity: Entity | None = None):
        self._bindings._verify(world.schemas, self.TYPE_ID)
        self._callable = world.callable(self.TYPE_ID, entity)

    async def _invoke(self, method: str, arguments: tuple[object, ...], timeout_ms: int) -> object:
        self._bindings._verify(self._callable.world.schemas, self.TYPE_ID)
        value = await self._callable.call(method, self._bindings._convert(arguments, False), timeout_ms=timeout_ms)
        member = self._members()[method]
        return None if member["result"] is None else self._bindings._convert(value, True)

    async def start_call(self, method: str, arguments: tuple[object, ...] = (), *, timeout_ms: int = 30000) -> GeneratedCall[object]:
        self._bindings._verify(self._callable.world.schemas, self.TYPE_ID)
        call = await self._callable.start(method, self._bindings._convert(arguments, False), timeout_ms=timeout_ms)
        return GeneratedCall(call, self._bindings, self._members()[method]["result"] is None)

    async def _start_streaming(self, method: str, arguments: tuple[object, ...], timeout_ms: int) -> GeneratedStreamCall[object]:
        self._bindings._verify(self._callable.world.schemas, self.TYPE_ID)
        call = await self._callable.start(method, self._bindings._convert(arguments, False), timeout_ms=timeout_ms)
        return GeneratedStreamCall(call, self._bindings, self._members()[method]["result"] is None)

    def _members(self):
        from .execution import methods
        return methods(self._callable.world.schemas, self.TYPE_ID)


def _typed_context(context: CallContext) -> CallContext:
    if context.entity is not None:
        if context.streams is not None:
            return StreamingBehaviourContext(context.world, context.entity, context.concrete,
                                             context.cancellation, context.timeout_ms, context.streams)
        return BehaviourContext(context.world, context.entity, context.concrete,
                                context.cancellation, context.timeout_ms)
    if context.streams is not None:
        return StreamingServiceContext(context.world, None, context.concrete,
                                       context.cancellation, context.timeout_ms, context.streams)
    return ServiceContext(context.world, None, context.concrete, context.cancellation, context.timeout_ms)


def bind_generated(concrete: str, bindings: Bindings, handlers: dict[str, HandlerMethod]) -> PluginBinding:
    captured = dict(handlers)

    async def register(world: World) -> Registration:
        return await register_generated(world, concrete, bindings, captured, typed_context=True)

    return PluginBinding(concrete, register, lambda world: generated_handler(world, concrete, bindings, captured, typed_context=True))


async def register_generated(world: World, concrete: str, bindings: Bindings,
                             handlers: dict[str, HandlerMethod], *, typed_context: bool = False) -> Registration:
    return await world.register(concrete, generated_handler(world, concrete, bindings, handlers, typed_context=typed_context))


def generated_handler(world: World, concrete: str, bindings: Bindings,
                      handlers: dict[str, HandlerMethod], *, typed_context: bool = False):
    from .execution import methods
    bindings._verify(world.schemas, concrete)
    if type(handlers) is not dict:
        raise ValueError("expected a method-name to async-function dictionary")
    supported = methods(world.schemas, concrete)
    if set(handlers) != set(supported) or any(not callable(h) for h in handlers.values()):
        raise ValueError("handlers must cover every concrete/inherited method exactly")
    handlers = dict(handlers)  # One immutable function table for this connection.

    async def dispatch(context, method, arguments):
        member = supported[method]
        if context.streams is not None:
            context.streams._bindings = bindings
        typed = bindings._convert(arguments, True)
        result = handlers[method](_typed_context(context) if typed_context else context, *typed)
        if not inspect.isawaitable(result):
            raise ValueError("generated handler must return an awaitable")
        result = await result
        if member["result"] is None:
            if result is not None:
                raise ValueError("void handler must return None")
            return ()
        return bindings._convert(result, False)

    return dispatch


class GeneratedCall(Generic[T]):
    def __init__(self, call: Call, bindings: Bindings, void: bool):
        self._call, self._bindings, self._void = call, bindings, void

    async def streams(self) -> StreamScope | None:
        scope = await self._call.streams()
        if scope is not None:
            scope._bindings = self._bindings
        return scope

    async def wait(self) -> T:
        value = await self._call.wait()
        await self.streams()
        return cast(T, None if self._void else self._bindings._convert(value, True))

    async def cancel(self) -> bool:
        return await self._call.cancel()

    async def __aenter__(self) -> Self:
        return self

    async def __aexit__(self, *args: object) -> None:
        return await self._call.__aexit__(*args)

class GeneratedStreamCall(GeneratedCall[T]):
    async def streams(self) -> StreamScope:
        scope = await super().streams()
        if scope is None:
            raise ValueError("streaming contract has no stream scope")
        return scope
