"""Exact concrete event sources and generated payload conversion."""

from typing import ClassVar, Generic, TypeVar

from . import _cbor as cbor
from .errors import ValueError
from .execution import _inline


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
    def __init__(self, target, name, contract=None, *, bindings=None):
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

    async def publish(self, payload: T):
        if self._bindings is not None:
            payload = self._bindings._convert(payload, False)
        data = self._codec.encode(self._payload, payload)
        cbor.array(await self.world._request(27, [self._body, data]), 0)

    async def subscribe(self):
        from .subscriptions import EventSubscription
        return await self.world._client._subscriptions.start(EventSubscription(self), 26, self._body)

    def _decode(self, payload):
        value = self._codec.decode(self._payload, payload)
        return value if self._bindings is None else self._bindings._convert(value, True)


class EventBinding(Generic[T]):
    """Generated event metadata, selecting a concrete instance through source()."""

    CONTRACT: ClassVar[str]
    NAME: ClassVar[str]
    _bindings: ClassVar[object]

    @classmethod
    def source(cls, world, concrete, entity=None) -> EventSource[T]:
        cls._bindings._verify(world.schemas, cls.CONTRACT)
        return EventSource(world.callable(concrete, entity), cls.NAME, cls.CONTRACT, bindings=cls._bindings)
