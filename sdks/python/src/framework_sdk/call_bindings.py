"""Generated concrete clients and named-value implementation adapters."""

import inspect
from typing import ClassVar

from .bindings import Bindings
from .world import World
from .errors import ValueError


class GeneratedCallable:
    TYPE_ID: str
    PACKAGE_FINGERPRINT: str
    _bindings: ClassVar[Bindings]

    def __init__(self, world: World, entity=None):
        self._bindings._verify(world.schemas, self.TYPE_ID)
        self._callable = world.callable(self.TYPE_ID, entity)

    async def _invoke(self, method, arguments, timeout_ms):
        self._bindings._verify(self._callable.world.schemas, self.TYPE_ID)
        value = await self._callable.call(method, self._bindings._convert(arguments, False), timeout_ms=timeout_ms)
        member = self._members()[method]
        return None if member["result"] is None else self._bindings._convert(value, True)

    async def start_call(self, method, arguments=(), *, timeout_ms=30000):
        self._bindings._verify(self._callable.world.schemas, self.TYPE_ID)
        call = await self._callable.start(method, self._bindings._convert(arguments, False), timeout_ms=timeout_ms)
        return GeneratedCall(call, self._bindings, self._members()[method]["result"] is None)

    def _members(self):
        from .execution import methods
        return methods(self._callable.world.schemas, self.TYPE_ID)


async def register_generated(world, concrete, bindings, handlers):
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
        result = handlers[method](context, *typed)
        if not inspect.isawaitable(result):
            raise ValueError("generated handler must return an awaitable")
        result = await result
        if member["result"] is None:
            if result is not None:
                raise ValueError("void handler must return None")
            return ()
        return bindings._convert(result, False)

    return await world.register(concrete, dispatch)


class GeneratedCall:
    def __init__(self, call, bindings, void):
        self._call, self._bindings, self._void = call, bindings, void

    async def streams(self):
        scope = await self._call.streams()
        if scope is not None:
            scope._bindings = self._bindings
        return scope

    async def wait(self):
        value = await self._call.wait()
        await self.streams()
        return None if self._void else self._bindings._convert(value, True)

    async def cancel(self):
        return await self._call.cancel()

    async def __aenter__(self):
        return self

    async def __aexit__(self, *args):
        return await self._call.__aexit__(*args)
