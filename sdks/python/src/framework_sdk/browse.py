"""Bounded metadata keyset pages, independently decoded from the wire."""
from dataclasses import dataclass
from enum import IntEnum

from . import _cbor as cbor
from .errors import ProtocolError, ValueError
from .values import Entity, Scope


class BrowseKind(IntEnum):
    ENTITY = 0
    BEHAVIOUR = 1
    SERVICE = 2
    SYSTEM = 3
    COMPONENT = 4
    REPORT = 5


@dataclass(frozen=True, order=True)
class BrowseKey:
    id: int
    type_id: str


@dataclass(frozen=True)
class BrowseRequest:
    kind: BrowseKind
    entity: Entity | None = None
    search: str = ""
    after: BrowseKey | None = None
    limit: int = 100


@dataclass(frozen=True)
class BrowseRow:
    key: BrowseKey
    status: int
    message: str


@dataclass(frozen=True)
class BrowsePage:
    scope: Scope
    exists: bool
    rows: tuple[BrowseRow, ...]
    next: BrowseKey | None


def _lower(value: str) -> str:
    return value.translate(str.maketrans("ABCDEFGHIJKLMNOPQRSTUVWXYZ", "abcdefghijklmnopqrstuvwxyz"))


def _valid_key(kind, entity, key):
    if type(key) is not BrowseKey or type(key.id) is not int or not 0 <= key.id < (1 << 64) or type(key.type_id) is not str:
        return False
    if kind in (BrowseKind.ENTITY, BrowseKind.REPORT):
        return key.id > 0 and not key.type_id
    if kind in (BrowseKind.SERVICE, BrowseKind.SYSTEM):
        return key.id == 0 and bool(key.type_id)
    return key.id > 0 and bool(key.type_id) and (entity is None or entity == key.id)


def plan(world, request):
    if type(request) is not BrowseRequest or type(request.kind) is not BrowseKind:
        raise ValueError("invalid browse request")
    kind = request.kind
    entity = None if request.entity is None else world._entity(request.entity)
    if ((kind == BrowseKind.COMPONENT and entity is None)
            or (entity is not None and kind not in (BrowseKind.COMPONENT, BrowseKind.BEHAVIOUR))
            or type(request.search) is not str or len(request.search.encode("utf-8")) > 256
            or type(request.limit) is not int or not 1 <= request.limit <= 128
            or (request.after is not None and not _valid_key(kind, entity, request.after))):
        raise ValueError("invalid browse request")
    after = request.after
    return [int(kind), [] if entity is None else [entity], request.search,
            [] if after is None else [[after.id, after.type_id]], request.limit]


def result(codec, request, body):
    exists, raw_rows, raw_next = cbor.array(body, 3)
    exists = cbor.boolean(exists)
    entity = None if request.entity is None else request.entity.id
    kind = request.kind
    if not exists and entity is None:
        raise ProtocolError("invalid browse existence")
    def key(id_, type_id):
        value = BrowseKey(cbor.uint(id_), cbor.text(type_id))
        if not _valid_key(kind, entity, value):
            raise ProtocolError("invalid browse key")
        return value
    previous = request.after
    rows = []
    for raw in cbor.array(raw_rows):
        id_, type_id, status, message = cbor.array(raw, 4)
        identity = key(id_, type_id)
        status, message = cbor.uint(status, 8), cbor.text(message)
        if previous is not None and identity <= previous:
            raise ProtocolError("unordered browse rows")
        previous = identity
        if identity.type_id and codec.schemas._declaration(identity.type_id)["kind"] != kind.name.lower():
            raise ProtocolError("invalid browse declaration")
        if kind == BrowseKind.REPORT:
            valid = status <= 2 and len(message.encode("utf-8")) <= 4096 and (status == 2 or not message)
            searchable = message
        else:
            valid = not message and status in ((0,) if kind in (BrowseKind.ENTITY, BrowseKind.COMPONENT) else (1, 2))
            searchable = str(identity.id) if kind == BrowseKind.ENTITY else identity.type_id
        if not valid or _lower(request.search) not in _lower(searchable):
            raise ProtocolError("invalid browse row")
        rows.append(BrowseRow(identity, status, message))
    cbor.array(raw_next)
    if len(raw_next) > 1:
        raise ProtocolError("invalid browse continuation")
    next_key = key(*cbor.array(raw_next[0], 2)) if raw_next else None
    if (len(rows) > request.limit or (not exists and (rows or next_key is not None))
            or (next_key is not None and ((request.after is not None and next_key <= request.after)
                                         or (previous is not None and next_key < previous)))):
        raise ProtocolError("invalid browse page")
    return BrowsePage(codec.scope, exists, tuple(rows), next_key)
