"""Dynamic values retain nominal identities, option arms and world context."""

from copy import deepcopy
from dataclasses import dataclass
from typing import Generic, TypeVar, TYPE_CHECKING
from weakref import ReferenceType, WeakKeyDictionary, ref

if TYPE_CHECKING:
    from .world import World
    from .plugin import PluginBinding, PluginImplementation

from . import _cbor as cbor
from .errors import ValueError

T = TypeVar("T")
E = TypeVar("E")


@dataclass(frozen=True, eq=False)
class Scope:
    """One connection's context for one authorized world (identity equality)."""
    world: int

    def bind_world(self, world: 'World') -> None:
        _live_worlds[self] = ref(world)


_live_worlds: WeakKeyDictionary[Scope, ReferenceType['World']] = WeakKeyDictionary()


@dataclass(frozen=True)
class Entity:
    scope: Scope
    id: int

    def __post_init__(self):
        if type(self.id) is not int or not 0 < self.id < 1 << 64:
            raise ValueError("entity ID must be a nonzero u64")

    async def attach_behaviour(self, implementation: 'PluginImplementation | PluginBinding') -> None:
        reference = _live_worlds.get(self.scope)
        world = reference() if reference is not None else None
        if world is None:
            raise ValueError("resolve the entity using its live world before attaching an implementation")
        await world.attach_behaviour(self, implementation)


@dataclass(frozen=True)
class Blob:
    scope: Scope
    key: bytes


@dataclass(frozen=True)
class Behaviour:
    entity: Entity
    type_id: str


@dataclass(frozen=True)
class Service:
    scope: Scope
    type_id: str


@dataclass(frozen=True)
class Named:
    type_id: str
    value: object


@dataclass(frozen=True)
class Some(Generic[T]):
    value: T


@dataclass(frozen=True)
class Result(Generic[T, E]):
    ok: bool
    value: T | E | None = None


@dataclass(frozen=True)
class Variant:
    case: str
    value: object = None


class ValueCodec:
    """Bounded schema-directed conversion, independent of Rust application code."""

    def __init__(self, schemas, scope: Scope, limits=cbor.Limits()):
        self.schemas = schemas
        self.scope = scope
        self.limits = limits

    def encode(self, ty, value):
        return cbor.encode(self._convert(ty, value, False), self.limits)

    def decode(self, ty, data):
        return self._convert(ty, cbor.decode(data, self.limits), True)

    def encode_component(self, type_id, value):
        return self.encode(self.schemas._component(type_id), value)

    def decode_component(self, type_id, data):
        return self.decode(self.schemas._component(type_id), data)

    def _convert(self, ty, value, reading, stream=None):
        items = 0

        def require(condition):
            if not condition:
                raise ValueError("value does not match exact schema/context")

        def sequence(v, size=None):
            require(type(v) in (list, tuple) and len(v) <= self.limits.max_array)
            require(size is None or len(v) == size)
            return v

        def integer(v, bits=64, signed=False):
            lower = -(1 << (bits - 1)) if signed else 0
            upper = (1 << (bits - int(signed))) - 1
            require(type(v) is int and lower <= v <= upper)
            return v

        def record(fields, v, depth):
            require(len(fields) <= self.limits.max_array)
            if reading:
                sequence(v, len(fields))
                return {f["name"]: walk(f["value"], x, depth + 1)
                        for f, x in zip(fields, v)}
            require(type(v) is dict and set(v) == {f["name"] for f in fields})
            return [walk(f["value"], v[f["name"]], depth + 1) for f in fields]

        def payload(index, payload_ty, v, depth):
            if reading:
                sequence(v, 1 if payload_ty is None else 2)
                return None if payload_ty is None else walk(payload_ty, v[1], depth + 1)
            if payload_ty is None:
                require(v is None)
                return [index]
            return [index, walk(payload_ty, v, depth + 1)]

        def concrete(type_id, expected, kind):
            declaration = self.schemas._declaration(type_id)
            require(declaration["kind"] == kind)
            require(self.schemas._implements(type_id, expected))

        def walk(ty, v, depth):
            nonlocal items
            items += 1
            require(depth <= self.limits.max_depth and items <= self.limits.max_items)
            kind = ty["kind"]
            arg = ty.get("value")
            if kind == "named":
                definition = self.schemas._definition(arg)
                if reading:
                    return Named(arg, walk(definition, v, depth + 1))
                require(type(v) is Named and v.type_id == arg)
                return walk(definition, v.value, depth + 1)
            if kind in ("component", "record"):
                return record(ty["fields"], v, depth)
            if kind == "alias":
                return walk(arg, v, depth + 1)
            if kind == "enum":
                cases = ty["cases"]
                if reading:
                    require(integer(v) < len(cases))
                    return cases[v]
                require(type(v) is str and v in cases)
                return cases.index(v)
            if kind == "flags":
                cases = ty["cases"]
                if reading:
                    sequence(v)
                    require(all(integer(x) < len(cases) for x in v))
                    require(all(a < b for a, b in zip(v, v[1:])))
                    return frozenset(cases[x] for x in v)
                require(type(v) in (set, frozenset) and v <= set(cases))
                return [i for i, case in enumerate(cases) if case in v]
            if kind == "variant":
                cases = ty["cases"]
                if reading:
                    sequence(v)
                    require(len(v) > 0 and integer(v[0]) < len(cases))
                    case = cases[v[0]]
                    return Variant(case["name"], payload(v[0], case["payload"], v, depth))
                require(type(v) is Variant)
                indexes = [i for i, case in enumerate(cases) if case["name"] == v.case]
                require(len(indexes) == 1)
                index = indexes[0]
                return payload(index, cases[index]["payload"], v.value, depth)
            if kind == "list" and arg == {"kind": "primitive", "value": "u8"}:
                if reading:
                    require(type(v) is bytes)
                    return v
                if type(v) is bytes:
                    require(len(v) <= self.limits.max_bytes)
                    return v
                sequence(v)
                return bytes(integer(x, 8) for x in v)
            if kind == "list":
                return [walk(arg, x, depth + 1) for x in sequence(v)]
            if kind == "tuple":
                values = [walk(t, x, depth + 1) for t, x in zip(arg, sequence(v, len(arg)))]
                return tuple(values) if reading else values
            if kind == "option":
                if reading:
                    sequence(v)
                    require(len(v) <= 1)
                    return None if not v else Some(walk(arg, v[0], depth + 1))
                if v is None:
                    return []
                require(type(v) is Some)
                return [walk(arg, v.value, depth + 1)]
            if kind == "result":
                if reading:
                    sequence(v)
                    require(len(v) > 0 and integer(v[0]) in (0, 1))
                    return Result(v[0] == 0, payload(v[0], arg["ok" if v[0] == 0 else "error"], v, depth))
                require(type(v) is Result and type(v.ok) is bool)
                return payload(0 if v.ok else 1, arg["ok" if v.ok else "error"], v.value, depth)
            if kind in ("behaviour-ref", "service-ref"):
                if kind == "behaviour-ref":
                    if reading:
                        sequence(v, 2)
                        entity, type_id = Entity(self.scope, integer(v[0])), v[1]
                    else:
                        require(type(v) is Behaviour and v.entity.scope is self.scope)
                        entity, type_id = v.entity, v.type_id
                    concrete(type_id, arg, "behaviour")
                    return Behaviour(entity, type_id) if reading else [entity.id, type_id]
                if reading:
                    type_id = v
                else:
                    require(type(v) is Service and v.scope is self.scope)
                    type_id = v.type_id
                concrete(type_id, arg, "service")
                return Service(self.scope, type_id) if reading else type_id
            if kind == "stream" and stream is not None:
                return stream(arg, v, reading)
            require(kind == "primitive")  # Streams have no ordinary value encoding.
            if arg in ("u8", "u16", "u32", "u64", "s8", "s16", "s32", "s64"):
                return integer(v, int(arg[1:]), arg[0] == "s")
            if arg == "bool":
                require(type(v) is bool)
                return v
            if arg in ("f32", "f64"):
                width = int(arg[1:])
                if reading:
                    require(type(v) is cbor.Float and v.width == width)
                    return v.value
                require(type(v) is float)
                return cbor.Float(width, v)
            if arg in ("char", "string"):
                require(type(v) is str)
                if arg == "char":
                    require(len(v) == 1 and not 0xD800 <= ord(v) <= 0xDFFF)
                return v
            if arg == "entity-ref":
                if reading:
                    return Entity(self.scope, integer(v))
                require(type(v) is Entity and v.scope is self.scope)
                return v.id
            if arg == "blob":
                if reading:
                    require(type(v) is bytes)
                    return Blob(self.scope, v)
                require(type(v) is Blob and v.scope is self.scope and type(v.key) is bytes)
                return v.key
            raise ValueError("unsupported value type")

        try:
            return walk(ty, value, 0)
        except (KeyError, TypeError, IndexError, RecursionError) as error:
            raise ValueError("invalid schema or value structure") from error


@dataclass(frozen=True)
class StreamValue:
    id: int
    element: object


@dataclass(frozen=True)
class CallValue:
    value: object
    streams: tuple[StreamValue, ...]


class StreamId(int, Generic[T]):
    """A producer-local declaration number; only a StreamScope creates endpoints."""

    def __new__(cls, value):
        if type(value) is not int or not 0 < value < 1 << 64:
            raise ValueError("stream ID must be a nonzero u64")
        return int.__new__(cls, value)


class CallValueCodec(ValueCodec):
    """Explicit transient profile. Ordinary ValueCodec still rejects streams."""

    def __init__(self, schemas, scope, limits=cbor.Limits(), *, max_streams=16):
        super().__init__(schemas, scope, limits)
        if type(max_streams) is not int or max_streams <= 0:
            raise ValueError("invalid stream declaration limit")
        self.max_streams = max_streams

    def _call(self, ty, value, reading):
        declarations = []
        seen = set()
        def stream(element, value, reading):
            if type(value) not in (int, StreamId) or not 0 < value < 1 << 64:
                raise ValueError("stream ID must be a nonzero u64")
            if value in seen or len(seen) >= self.max_streams:
                raise ValueError("duplicate stream ID or declaration limit")
            seen.add(value)
            declarations.append(StreamValue(int(value), deepcopy(element)))
            return StreamId(int(value)) if reading else int(value)
        converted = self._convert(ty, value, reading, stream)
        return CallValue(converted, tuple(declarations))

    def encode_declared(self, ty, value):
        converted = self._call(ty, value, False)
        return cbor.encode(converted.value, self.limits), converted.streams

    def encode(self, ty, value):
        return self.encode_declared(ty, value)[0]

    def decode(self, ty, data):
        return self._call(ty, cbor.decode(data, self.limits), True)
