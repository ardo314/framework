"""Exact concrete event sources and generated payload conversion."""

from __future__ import annotations

from typing import ClassVar, Generic, TypeVar, TYPE_CHECKING

from . import _cbor as cbor
from .errors import ValueError
from .execution import CallContext, Callable, _inline
from .values import Entity
from .world import World

if TYPE_CHECKING:
    from .bindings import Bindings
    from .subscriptions import EventSubscription


def _ancestors(schemas, root):
    pending, seen, work = [root], set(), 0
    while pending:
        current = pending.pop()
        if current in seen:
            continue
        seen.add(current)
        declaration = schemas._declaration(current)
        work += 1 + len(declaration["members"])
        if work + len(pending) > 32768:
            raise ValueError("event contract work limit")
        yield current, declaration
        pending.extend(declaration["implements"])


T = TypeVar("T")


class EventSource(Generic[T]):
    def __init__(self, target: Callable, name: str, contract: str | None = None, *, bindings: Bindings | None = None):
        self.world = target.world
        contract = target.concrete if contract is None else contract
        if type(name) is not str or contract not in {i for i, _ in _ancestors(self.world.schemas, target.concrete)}:
            raise ValueError("event contract is unrelated to concrete source")
        payload = None
        for _, declaration in _ancestors(self.world.schemas, contract):
            for member in declaration["members"]:
                if member["name"] == name and member["kind"] == "event":
                    payload = member["payload"]
                    break
            if payload is not None:
                break
        if payload is None:
            raise ValueError("unknown event in selected contract")
        _inline(self.world.schemas, [payload])
        self._payload = payload
        self._codec = self.world.codec
        self._bindings = bindings
        self._body = [target.target, [] if target.entity is None else [self.world._entity(target.entity)],
                      target.concrete, self.world.schemas.fingerprint(target.concrete),
                      contract, self.world.schemas.fingerprint(contract), name]

    async def publish(self, payload: T) -> None:
        value = payload if self._bindings is None else self._bindings._convert(payload, False)
        data = self._codec.encode(self._payload, value)
        cbor.array(await self.world._request(27, [self._body, data]), 0)

    async def subscribe(self) -> EventSubscription[T]:
        from .subscriptions import EventSubscription
        return await self.world._client._subscriptions.start(EventSubscription(self), 26, self._body)

    def _decode(self, payload):
        value = self._codec.decode(self._payload, payload)
        return value if self._bindings is None else self._bindings._convert(value, True)


class EventBinding(Generic[T]):
    """Generated event metadata, selecting a concrete instance through source()."""

    CONTRACT: ClassVar[str]
    NAME: ClassVar[str]
    _bindings: ClassVar[Bindings]

    @classmethod
    def source(cls, world: World, concrete: str, entity: Entity | None = None) -> EventSource[T]:
        cls._bindings._verify(world.schemas, cls.CONTRACT)
        return EventSource(world.callable(concrete, entity), cls.NAME, cls.CONTRACT, bindings=cls._bindings)

    @classmethod
    async def publish(cls, context: CallContext, payload: T) -> None:
        """Publish on the actual concrete invocation target using its scoped entity."""
        await cls.source(context.world, context.concrete, context.entity).publish(payload)
