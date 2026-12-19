"""Generated dataclasses adapt to the existing dynamic values and wire codec."""

from typing import TYPE_CHECKING, ClassVar, Mapping, Self, cast

from .world import Component, Revision, World
from .queries import EntityFilter, QueryResult, RelationshipMatch
from .errors import ValueError
from .schema import Schemas
from .values import Entity, Named, Result, Some, Variant, ValueCodec


if TYPE_CHECKING:
    from .subscriptions import QuerySubscription


class ValueBinding:
    TYPE_ID: ClassVar[str]
    PACKAGE_FINGERPRINT: ClassVar[str]
    _bindings: ClassVar["Bindings"]

    def to_dynamic(self) -> object:
        """Convert generated shapes; encode() additionally validates schema/scalars."""
        return self._bindings._convert(self, False)

    @classmethod
    def from_dynamic(cls, value: object) -> Self:
        result = cls._bindings._convert(value, True, component=cls if issubclass(cls, ComponentBinding) else None)
        if type(result) is not cls:
            raise ValueError("wrong generated nominal type")
        return result

    def encode(self, codec: ValueCodec) -> bytes:
        self._bindings._verify(codec.schemas, self.TYPE_ID)
        value = self.to_dynamic()
        if isinstance(self, ComponentBinding):
            return codec.encode_component(self.TYPE_ID, value)
        return codec.encode({"kind": "named", "value": self.TYPE_ID}, value)

    @classmethod
    def decode(cls, codec: ValueCodec, data: bytes) -> Self:
        cls._bindings._verify(codec.schemas, cls.TYPE_ID)
        if issubclass(cls, ComponentBinding):
            value = codec.decode_component(cls.TYPE_ID, data)
        else:
            value = codec.decode({"kind": "named", "value": cls.TYPE_ID}, data)
        return cls.from_dynamic(value)


class ComponentBinding(ValueBinding):
    @classmethod
    async def subscribe(cls, world: World, *, filter: EntityFilter = EntityFilter(), related: tuple[RelationshipMatch, ...] = ()) -> 'QuerySubscription[Self]':
        return cast('QuerySubscription[Self]', await world.subscribe_query(filter=filter, project=(cls,), related=related))

    @classmethod
    async def query(cls, world: World, *, filter: EntityFilter = EntityFilter(), related: tuple[RelationshipMatch, ...] = ()) -> QueryResult[Self]:
        return cast(QueryResult[Self], await world.query(filter=filter, project=(cls,), related=related))

    @classmethod
    async def get(cls, world: World, entity: Entity) -> Component[Self]:
        cls._bindings._verify(world.schemas, cls.TYPE_ID)
        read = await world.get_component(entity, cls.TYPE_ID)
        return Component(None if read.value is None else cls.from_dynamic(read.value), read.revision)

    async def set(self, world: World, entity: Entity, *, expected: Revision | None = None) -> None:
        self._bindings._verify(world.schemas, self.TYPE_ID)
        await world.set_component(entity, self.TYPE_ID, self.to_dynamic(), expected=expected)

    @classmethod
    async def remove(cls, world: World, entity: Entity, *, expected: Revision | None = None) -> bool:
        cls._bindings._verify(world.schemas, cls.TYPE_ID)
        return await world.remove_component(entity, cls.TYPE_ID, expected=expected)


class Bindings:
    """An exact generated schema graph and its Python class registry."""

    def __init__(self, schemas: Schemas):
        self.schemas = schemas
        self._classes = {}
        self._fields = {}

    @classmethod
    def for_package(cls, row: tuple[str, str, bytes],
                    dependencies: tuple["Bindings", ...] = ()) -> "Bindings":
        """Compose one package with the bindings exported by its dependencies."""
        if type(row) is not tuple or len(row) != 3 or type(row[0]) is not str:
            raise ValueError("invalid generated package row")
        rows = {}
        for dependency in dependencies:
            for identity, dependency_row in dependency.schemas._rows.items():
                if identity in rows and rows[identity] != dependency_row:
                    raise ValueError("conflicting generated dependency fingerprint")
                rows[identity] = dependency_row
        if row[0] in rows:
            raise ValueError("duplicate generated root package")
        rows[row[0]] = row
        result = cls(Schemas([list(schema_row) for schema_row in rows.values()]))
        for dependency in dependencies:
            for type_id, binding in dependency._classes.items():
                fields = dependency._fields[type_id]
                if type_id in result._classes and (
                    result._classes[type_id] is not binding or result._fields[type_id] != fields
                ):
                    raise ValueError("conflicting generated dependency binding")
                result._classes[type_id] = binding
                result._fields[type_id] = dict(fields)
        return result

    def register(self, cls: type[ValueBinding], type_id: str, fields: Mapping[str, str]) -> None:
        if (not issubclass(cls, ValueBinding) or type_id in self._classes
                or cls.__dict__.get("_bindings") is not None):
            raise ValueError("duplicate or invalid generated binding")
        definition = (self.schemas._component(type_id) if issubclass(cls, ComponentBinding)
                      else self.schemas._definition(type_id))
        expected = {f["name"] for f in definition.get("fields", [])}
        if set(fields) != expected or len(set(fields.values())) != len(fields):
            raise ValueError("invalid generated field mapping")
        self._classes[type_id] = cls
        self._fields[type_id] = dict(fields)
        cls.TYPE_ID = type_id
        cls.PACKAGE_FINGERPRINT = self.schemas.fingerprint(type_id)
        cls._bindings = self

    def type_for(self, type_id: str) -> type[ValueBinding]:
        try:
            return self._classes[type_id]
        except (KeyError, TypeError) as error:
            raise ValueError("unbound generated value identity") from error

    def _verify(self, schemas, type_id):
        todo = [type_id.split("/", 1)[0]]
        seen = set()
        while todo:
            package = todo.pop()
            if package in seen:
                continue
            seen.add(package)
            if schemas.fingerprint(package) != self.schemas.fingerprint(package):
                raise ValueError("generated package fingerprint mismatch")
            todo.extend(dep["package"] for dep in self.schemas._packages[package][1]["dependencies"])

    def _convert(self, value, reading, component=None):
        items = 0

        def require(condition):
            if not condition:
                raise ValueError("value does not match generated binding")

        def model(cls, v, depth):
            require(depth <= 32)
            type_id = cls.TYPE_ID
            is_component = issubclass(cls, ComponentBinding)
            definition = (self.schemas._component(type_id) if is_component else self.schemas._definition(type_id))
            kind = definition["kind"]
            fields = self._fields[type_id]
            if kind in ("component", "record"):
                require(len(fields) <= 4096)
                if reading:
                    require(type(v) is dict and set(v) == set(fields))
                    return cls(**{attr: walk(v[field], depth + 1) for field, attr in fields.items()})
                return {field: walk(getattr(v, attr), depth + 1) for field, attr in fields.items()}
            if kind == "variant":
                if reading:
                    require(type(v) is Variant)
                    return cls(case=v.case, value=walk(v.value, depth + 1))
                return Variant(v.case, walk(v.value, depth + 1))
            if reading:
                return cls(value=walk(v, depth + 1))
            return walk(v.value, depth + 1)

        def walk(v, depth):
            nonlocal items
            items += 1
            require(depth <= 32 and items <= 32768)
            if reading and type(v) is Named:
                cls = self.type_for(v.type_id)
                require(not issubclass(cls, ComponentBinding))
                return model(cls, v.value, depth + 1)
            if not reading and isinstance(v, ValueBinding):
                cls = self.type_for(v.TYPE_ID)
                require(type(v) is cls)
                data = model(cls, v, depth + 1)
                return data if issubclass(cls, ComponentBinding) else Named(v.TYPE_ID, data)
            if not reading:
                require(type(v) is not Named)
            if type(v) is Some:
                return Some(walk(v.value, depth + 1))
            if type(v) is Result:
                return Result(v.ok, walk(v.value, depth + 1))
            if type(v) is Variant:
                return Variant(v.case, walk(v.value, depth + 1))
            if type(v) in (tuple, list):
                require(len(v) <= 4096)
                converted = [walk(x, depth + 1) for x in v]
                return tuple(converted) if type(v) is tuple else converted
            if type(v) is dict:
                require(len(v) <= 4096)
                return {key: walk(x, depth + 1) for key, x in v.items()}
            return v

        try:
            return model(component, value, 0) if component is not None else walk(value, 0)
        except (AttributeError, TypeError, RecursionError) as error:
            raise ValueError("invalid generated value structure") from error
