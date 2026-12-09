"""Generated concrete clients and named-value implementation adapters."""

import inspect
from typing import ClassVar

from .bindings import Bindings
from .world import World
from .errors import ValueError
from .execution import signature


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

    def _members(self):
        from .execution import methods
        return methods(self._callable.world.schemas, self.TYPE_ID)


async def register_generated(world, concrete, bindings, handlers):
    from .execution import methods, _StreamUnsupported
    bindings._verify(world.schemas, concrete)
    if type(handlers) is not dict:
        raise ValueError("expected a method-name to async-function dictionary")
    members = methods(world.schemas, concrete)
    supported = {}
    for name in members:
        try:
            signature(world, concrete, name)
        except _StreamUnsupported:
            continue  # Stream-bearing signatures remain unavailable in this slice.
        supported[name] = members[name]
    if set(handlers) != set(supported) or any(not callable(h) for h in handlers.values()):
        raise ValueError("handlers must cover every inline concrete/inherited method exactly")
    handlers = dict(handlers)  # One immutable function table for this connection.

    async def dispatch(context, method, arguments):
        member = supported[method]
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
