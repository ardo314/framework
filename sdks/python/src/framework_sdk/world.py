"""World state operations; all execution and I/O stay outside runtime world access."""

from __future__ import annotations

from dataclasses import dataclass, field
from enum import IntEnum
from typing import TYPE_CHECKING, Awaitable, Callable, Generic, Sequence, TypeVar

from . import _cbor as cbor
from .errors import ProtocolError, ValueError
from .schema import Schemas
from .values import Behaviour, Entity, Scope, ValueCodec
from .queries import (ComponentColumn, EntityFilter, Presence, PresenceKind, QueryResult,
                      QueryRow, RelationshipMatch, RelationshipStep, _sequence)
from .browse import BrowseRequest, BrowsePage, plan as browse_plan, result as browse_result

if TYPE_CHECKING:
    from .bindings import ComponentBinding
    from .client import Client
    from .execution import CallContext, Callable as RemoteCallable, Registration
    from .subscriptions import QuerySubscription, InstanceSubscription
    from .blobs import Blobs
    from .plugin import PluginBinding, PluginImplementation

T = TypeVar("T")


@dataclass(frozen=True)
class Revision:
    scope: Scope
    entity: int
    type_id: str
    token: bytes = field(repr=False)


@dataclass(frozen=True)
class Component(Generic[T]):
    value: T | None  # None means absent.
    revision: Revision


class WorldState(IntEnum):
    INACTIVE = 0
    RUNNING = 1
    PAUSED = 2


class LifecycleAction(IntEnum):
    INSPECT = 0
    START = 1
    PAUSE = 2
    STOP = 3


class PluginState(IntEnum):
    PENDING = 0
    READY = 1
    FAILED = 2


class Availability(IntEnum):
    UNAVAILABLE = 1
    AVAILABLE = 2


@dataclass(frozen=True)
class LifecycleStatus:
    scope: Scope
    state: WorldState
    generation: int


@dataclass(frozen=True)
class LifecycleReport:
    status: PluginState
    message: str


@dataclass(frozen=True)
class BehaviourInstance:
    address: Behaviour
    availability: Availability


@dataclass(frozen=True)
class SingletonInstance:
    scope: Scope
    type_id: str
    availability: Availability


@dataclass(frozen=True)
class Instances:
    scope: Scope
    behaviours: tuple[BehaviourInstance, ...]
    services: tuple[SingletonInstance, ...]
    systems: tuple[SingletonInstance, ...]
    reports: tuple[LifecycleReport, ...]


@dataclass(frozen=True)
class Relationship:
    source: Entity
    type_id: str
    target: Entity


def _enum(enum, value):
    if cbor.uint(value, 8) not in tuple(int(member) for member in enum):
        raise ProtocolError("unknown enum value")
    return enum(value)


def _lifecycle(scope, body):
    state, generation = cbor.array(body, 2)
    return LifecycleStatus(scope, _enum(WorldState, state), cbor.uint(generation))


class World:
    blobs: Blobs

    @property
    def scope(self) -> Scope:
        return self._scope

    def callable(self, concrete: str, entity: Entity | None = None) -> RemoteCallable:
        from .execution import Callable
        return Callable(self, concrete, entity)

    async def register(self, concrete: str, handler: Callable[[CallContext, str, tuple[object, ...]], Awaitable[object]]) -> Registration:
        return await self._client._execution.register(self, concrete, handler)

    async def ready(self) -> None:
        request = self._client._execution.lifecycle.get(self._scope.world)
        if request is None:
            request = await self.lifecycle()
        await self.report_lifecycle(request, PluginState.READY)

    def __init__(self, client: Client, scope: Scope, schemas: Schemas) -> None:
        self._client = client
        self._scope = scope
        self.schemas = schemas
        self.codec = ValueCodec(schemas, scope, client._limits)
        scope.bind_world(self)
        from .blobs import Blobs
        self.blobs = Blobs(self)

    def entity(self, local_id: int) -> Entity:
        self._client._check()
        return Entity(self._scope, local_id)

    def _entity(self, entity):
        self._client._check()
        if type(entity) is not Entity or entity.scope is not self._scope:
            raise ValueError("entity belongs to a different world or connection")
        return entity.id

    async def create_entity(self) -> Entity:
        return self.entity(cbor.uint(await self._client._request(self._scope.world, 4, [])))

    async def get_or_create_entity(self, key: str, *, existing: Entity | None = None) -> Entity:
        if type(key) is not str:
            raise ValueError("entity key must be a string")
        return self.entity(cbor.uint(await self._request(35, [key, 0 if existing is None else self._entity(existing)])))

    async def delete_entity(self, entity: Entity) -> None:
        cbor.array(await self._client._request(self._scope.world, 5, [self._entity(entity)]), 0)

    def _address(self, entity, type_id):
        local_id = self._entity(entity)
        self.schemas._component(type_id)
        return [local_id, type_id, self.schemas.fingerprint(type_id)]

    def _expected(self, revision, entity, type_id):
        if revision is None:
            return []
        if (type(revision) is not Revision or revision.scope is not self._scope
                or revision.entity != entity.id or revision.type_id != type_id):
            raise ValueError("revision belongs to a different component or connection")
        return [revision.token]

    async def get_component(self, entity: Entity, type_id: str) -> Component[object]:
        address = self._address(entity, type_id)
        value, token = cbor.array(await self._client._request(self._scope.world, 6, address), 2)
        cbor.array(value)
        if len(value) > 1:
            raise ProtocolError("invalid component option")
        revision = Revision(self._scope, entity.id, type_id, cbor.binary(token))
        decoded = None if not value else self.codec.decode_component(type_id, cbor.binary(value[0]))
        return Component(decoded, revision)

    async def set_component(self, entity: Entity, type_id: str, value: object, *, expected: Revision | None = None) -> None:
        address = self._address(entity, type_id)
        body = address + [self.codec.encode_component(type_id, value), self._expected(expected, entity, type_id)]
        cbor.array(await self._client._request(self._scope.world, 7, body), 0)

    async def remove_component(self, entity: Entity, type_id: str, *, expected: Revision | None = None) -> bool:
        body = self._address(entity, type_id) + [self._expected(expected, entity, type_id)]
        changed = await self._client._request(self._scope.world, 8, body)
        return cbor.boolean(changed)

    async def _request(self, operation, body):
        return await self._client._request(self._scope.world, operation, body)

    def _declaration(self, type_id, kind):
        self._client._check()
        if self.schemas._declaration(type_id)["kind"] != kind:
            raise ValueError(f"expected a {kind} declaration")
        return type_id

    def _wire_entity(self, value):
        local_id = cbor.uint(value)
        if local_id == 0:
            raise ProtocolError("entity ID zero is reserved")
        return self.entity(local_id)

    def _filter(self, value):
        if type(value) is not EntityFilter:
            raise ValueError("expected EntityFilter")
        predicates = []
        for group in (value.all, value.any, value.none):
            rows = []
            for presence in group:
                if type(presence) is not Presence or type(presence.kind) is not PresenceKind:
                    raise ValueError("expected a typed presence predicate")
                kind = ("component", "behaviour", "interface")[presence.kind]
                rows.append([int(presence.kind), self._declaration(presence.type_id, kind)])
            predicates.append(rows)
        identities = [] if value.entities is None else [[self._entity(e) for e in value.entities]]
        return predicates + [identities]

    def _paths(self, related):
        paths = []
        for match in _sequence(related):
            if type(match) is not RelationshipMatch:
                raise ValueError("expected RelationshipMatch")
            steps = []
            for step in match.path:
                if type(step) is not RelationshipStep or type(step.incoming) is not bool:
                    raise ValueError("expected a directed relationship step")
                steps.append([self._declaration(step.type_id, "relationship"), step.incoming])
            paths.append([steps, self._filter(match.target)])
        return paths

    def _query_plan(self, filter, project, related):
        from .bindings import ComponentBinding
        self._client._check()
        codec = self.codec
        columns = []
        decoders = []
        for column in _sequence(project):
            if isinstance(column, type) and issubclass(column, ComponentBinding):
                column._bindings._verify(self.schemas, column.TYPE_ID)
                type_id = column.TYPE_ID
                decoders.append(column)
            elif type(column) is str:
                type_id = column
                decoders.append(None)
            else:
                raise ValueError("projection must contain component IDs or generated component classes")
            self.schemas._component(type_id)
            columns.append([type_id, self.schemas.fingerprint(type_id)])
        body = [self._filter(filter), columns, self._paths(related)]
        return body, columns, decoders, codec

    def _query_result(self, body, columns, decoders, codec):
        echoed, rows = cbor.array(body, 2)
        metadata = []
        for value in cbor.array(echoed):
            type_id, fingerprint = cbor.array(value, 2)
            metadata.append([cbor.text(type_id), cbor.text(fingerprint)])
        if metadata != columns:
            raise ProtocolError("query projection correlation mismatch")
        return QueryResult(tuple(ComponentColumn(*column) for column in columns),
                           self._query_rows(rows, columns, decoders, codec))

    def _query_rows(self, rows, columns, decoders, codec):
        result = []
        previous = 0
        for row in cbor.array(rows):
            identity, cells = cbor.array(row, 2)
            entity = self._wire_entity(identity)
            if entity.id <= previous:
                raise ProtocolError("query roots must be unique and ascending")
            previous = entity.id
            cbor.array(cells, len(columns))
            values = []
            for (type_id, _), decoder, cell in zip(columns, decoders, cells):
                cbor.array(cell)
                if len(cell) > 1:
                    raise ProtocolError("invalid optional query cell")
                if not cell:
                    values.append(None)
                elif decoder is None:
                    values.append(codec.decode_component(type_id, cbor.binary(cell[0])))
                else:
                    values.append(decoder.decode(codec, cbor.binary(cell[0])))
            result.append(QueryRow(entity, tuple(values)))
        return tuple(result)

    async def query(self, *, filter: EntityFilter = EntityFilter(), project: Sequence[str | type[ComponentBinding]] = (), related: Sequence[RelationshipMatch] = ()) -> QueryResult[object]:
        """One consistent finite result, preserving ordered optional projection cells."""
        body, columns, decoders, codec = self._query_plan(filter, project, related)
        return self._query_result(await self._request(9, body), columns, decoders, codec)

    async def subscribe_query(self, *, filter: EntityFilter = EntityFilter(), project: Sequence[str | type[ComponentBinding]] = (), related: Sequence[RelationshipMatch] = ()) -> QuerySubscription[object]:
        from .subscriptions import QuerySubscription
        body, columns, decoders, codec = self._query_plan(filter, project, related)
        feed = QuerySubscription(self, columns, decoders, codec)
        return await self._client._subscriptions.start(feed, 23, body)

    async def subscribe_instances(self) -> InstanceSubscription:
        from .subscriptions import InstanceSubscription
        return await self._client._subscriptions.start(InstanceSubscription(self), 24, [])

    async def browse(self, request: BrowseRequest) -> BrowsePage:
        codec, body = self.codec, browse_plan(self, request)
        return browse_result(codec, request, await self._request(37, body))

    async def subscribe_browse(self, request: BrowseRequest):
        from .subscriptions import BrowseSubscription
        body = browse_plan(self, request)
        return await self._client._subscriptions.start(BrowseSubscription(self, request, self.codec), 38, body)

    async def attach_behaviour(self, entity: Entity, type_id: str | PluginImplementation | PluginBinding) -> None:
        if not isinstance(type_id, str):
            await self._client._plugins.attach(self, "behaviour", type_id, entity)
            return
        body = [self._entity(entity), self._declaration(type_id, "behaviour")]
        cbor.array(await self._request(10, body), 0)

    async def detach_behaviour(self, entity: Entity, type_id: str) -> bool:
        body = [self._entity(entity), self._declaration(type_id, "behaviour")]
        return cbor.boolean(await self._request(11, body))

    async def _singleton(self, kind, type_id, remove):
        self._declaration(type_id, "service" if kind == 0 else "system")
        result = await self._request(13 if remove else 12, [kind, type_id])
        if remove:
            return cbor.boolean(result)
        cbor.array(result, 0)

    async def declare_service(self, type_id: str) -> None:
        await self._singleton(0, type_id, False)

    async def attach_service(self, implementation: PluginImplementation | PluginBinding) -> None:
        await self._client._plugins.attach(self, "service", implementation)

    async def remove_service(self, type_id: str) -> bool:
        return await self._singleton(0, type_id, True)

    async def declare_system(self, type_id: str) -> None:
        await self._singleton(1, type_id, False)

    async def attach_system(self, implementation: PluginImplementation | PluginBinding) -> None:
        await self._client._plugins.attach(self, "system", implementation)

    async def remove_system(self, type_id: str) -> bool:
        return await self._singleton(1, type_id, True)

    async def _relationship(self, action, source, type_id, target):
        body = [action, self._entity(source), self._declaration(type_id, "relationship"), self._entity(target)]
        return cbor.boolean(await self._request(18, body))

    async def add_relationship(self, source: Entity, type_id: str, target: Entity) -> bool:
        return await self._relationship(0, source, type_id, target)

    async def remove_relationship(self, source: Entity, type_id: str, target: Entity) -> bool:
        return await self._relationship(1, source, type_id, target)

    async def relationships(self) -> tuple[Relationship, ...]:
        edges = []
        seen = set()
        for value in cbor.array(await self._request(18, [2, 0, "", 0])):
            source, type_id, target = cbor.array(value, 3)
            edge = Relationship(self._wire_entity(source), cbor.text(type_id), self._wire_entity(target))
            if edge in seen:
                raise ProtocolError("duplicate relationship tuple")
            seen.add(edge)
            edges.append(edge)
        return tuple(edges)

    async def instances(self, entity: Entity | None = None) -> Instances:
        body = [[] if entity is None else [self._entity(entity)]]
        return self._instances(await self._request(19, body), entity)

    def _instances(self, body, entity=None):
        behaviours, services, systems, reports = cbor.array(body, 4)
        attached = []
        seen = set()
        for row in cbor.array(behaviours):
            local_id, type_id, status = cbor.array(row, 3)
            address = Behaviour(self._wire_entity(local_id), cbor.text(type_id))
            if address in seen or (entity is not None and address.entity != entity):
                raise ProtocolError("invalid behaviour diagnostics context")
            seen.add(address)
            attached.append(BehaviourInstance(address, _enum(Availability, status)))
        def singletons(rows):
            result = []
            seen = set()
            for row in cbor.array(rows):
                type_id, status = cbor.array(row, 2)
                cbor.text(type_id)
                if type_id in seen:
                    raise ProtocolError("duplicate singleton diagnostics")
                seen.add(type_id)
                result.append(SingletonInstance(self._scope, type_id, _enum(Availability, status)))
            return tuple(result)
        diagnostics = []
        for row in cbor.array(reports):
            status, message = cbor.array(row, 2)
            cbor.text(message)
            status = _enum(PluginState, status)
            if len(message.encode("utf-8")) > 4096 or (status != PluginState.FAILED and message):
                raise ProtocolError("invalid lifecycle report diagnostic")
            diagnostics.append(LifecycleReport(status, message))
        return Instances(self._scope, tuple(attached), singletons(services), singletons(systems), tuple(diagnostics))

    async def lifecycle(self, action: LifecycleAction = LifecycleAction.INSPECT) -> LifecycleStatus:
        if type(action) is not LifecycleAction:
            raise ValueError("expected LifecycleAction")
        return _lifecycle(self._scope, await self._request(16, [int(action)]))

    async def report_lifecycle(self, request: LifecycleStatus, status: PluginState, message: str = "") -> None:
        if type(request) is not LifecycleStatus or request.scope is not self._scope:
            raise ValueError("lifecycle request belongs to a different world or connection")
        if type(status) is not PluginState or type(message) is not str:
            raise ValueError("invalid lifecycle report")
        try:
            valid = len(message.encode("utf-8")) <= 4096
        except UnicodeError as error:
            raise ValueError("invalid lifecycle message") from error
        if not valid or (status != PluginState.FAILED and message):
            raise ValueError("invalid lifecycle message")
        cbor.array(await self._request(17, [cbor.uint(request.generation), int(status), message]), 0)

    async def install_schemas(self, sources: Sequence[str]) -> None:
        sources = _sequence(sources)
        if not 1 <= len(sources) <= 16 or any(type(source) is not str for source in sources):
            raise ValueError("expected 1..16 schema source strings")
        cbor.array(await self._request(3, [list(sources)]), 0)

    async def ensure_schema(self, sources: Sequence[tuple[str, str, str]]) -> None:
        """Install the exact generated source closure and refresh world reflection."""
        sources = _sequence(sources)
        if not sources or any(type(row) not in (tuple, list) or len(row) != 3
                              or any(type(item) is not str for item in row) for row in sources):
            raise ValueError("expected exact package, fingerprint and source rows")
        rows = [list(row) for row in sources]
        cbor.array(await self._request(36, [rows]), 0)
        await self.refresh_schemas()

    async def refresh_schemas(self) -> Schemas:
        # Fetch/validate before replacing this view; failed refresh preserves its context.
        schemas = Schemas(await self._request(2, []))
        codec = ValueCodec(schemas, self._scope, self._client._limits)
        self.schemas, self.codec = schemas, codec
        return schemas
