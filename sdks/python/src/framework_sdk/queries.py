"""Finite structural queries and detached, world-scoped result rows."""

from dataclasses import dataclass
from enum import IntEnum
from typing import Generic, TypeVar

from .errors import ValueError
from .values import Entity

T = TypeVar("T")


def _sequence(value):
    if type(value) not in (tuple, list) or len(value) > 4096:
        raise ValueError("expected a bounded list or tuple")
    return tuple(value)


class PresenceKind(IntEnum):
    COMPONENT = 0
    BEHAVIOUR = 1
    INTERFACE = 2


@dataclass(frozen=True)
class Presence:
    kind: PresenceKind
    type_id: str

    @classmethod
    def component(cls, type_id: str):
        return cls(PresenceKind.COMPONENT, type_id)

    @classmethod
    def behaviour(cls, type_id: str):
        return cls(PresenceKind.BEHAVIOUR, type_id)

    @classmethod
    def interface(cls, type_id: str):
        return cls(PresenceKind.INTERFACE, type_id)


@dataclass(frozen=True)
class EntityFilter:
    all: tuple[Presence, ...] = ()
    any: tuple[Presence, ...] = ()
    none: tuple[Presence, ...] = ()
    entities: tuple[Entity, ...] | None = None

    def __post_init__(self):
        for key in ("all", "any", "none", "entities"):
            value = getattr(self, key)
            if key != "entities" or value is not None:
                object.__setattr__(self, key, _sequence(value))


@dataclass(frozen=True)
class RelationshipStep:
    type_id: str
    incoming: bool = False


@dataclass(frozen=True)
class RelationshipMatch:
    path: tuple[RelationshipStep, ...]
    target: EntityFilter = EntityFilter()

    def __post_init__(self):
        object.__setattr__(self, "path", _sequence(self.path))
        if not self.path:
            raise ValueError("a relationship path must contain at least one step")


@dataclass(frozen=True)
class ComponentColumn:
    type_id: str
    fingerprint: str


@dataclass(frozen=True)
class QueryRow(Generic[T]):
    entity: Entity
    components: tuple[T | None, ...]


@dataclass(frozen=True)
class QueryResult(Generic[T]):
    columns: tuple[ComponentColumn, ...]
    rows: tuple[QueryRow[T], ...]
