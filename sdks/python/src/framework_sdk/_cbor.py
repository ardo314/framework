"""Restricted CBOR primitives. No maps, null, tags or indefinite lengths."""

from dataclasses import dataclass
import math
import struct

from .errors import ProtocolError


@dataclass(frozen=True)
class Limits:
    max_bytes: int = 1024 * 1024
    max_depth: int = 32
    max_items: int = 32768
    max_array: int = 4096
    max_string: int = 256 * 1024

    def __post_init__(self):
        if (type(self.max_depth) is not int or not 0 <= self.max_depth <= 64
                or any(type(v) is not int or v <= 0 for v in
                       (self.max_bytes, self.max_items, self.max_array, self.max_string))):
            raise ProtocolError("invalid codec limits")


@dataclass(frozen=True)
class Float:
    width: int
    value: float


def uint(value, bits=64):
    if type(value) is not int or not 0 <= value < 1 << bits:
        raise ProtocolError(f"expected u{bits}")
    return value


def array(value, size=None):
    if type(value) is not list or (size is not None and len(value) != size):
        raise ProtocolError("unexpected array arity")
    return value


def text(value):
    if type(value) is not str:
        raise ProtocolError("expected text")
    return value


def binary(value):
    if type(value) is not bytes:
        raise ProtocolError("expected bytes")
    return value


def boolean(value):
    if type(value) is not bool:
        raise ProtocolError("expected bool")
    return value


def head(major, value):
    uint(value)
    if value < 24:
        return bytes([(major << 5) | value])
    for tag, size in ((24, 1), (25, 2), (26, 4), (27, 8)):
        if value < 1 << (size * 8):
            return bytes([(major << 5) | tag]) + value.to_bytes(size, "big")
    raise ProtocolError("integer overflow")


def encode(value, limits=Limits()):
    output = bytearray()
    items = 0

    def put(data):
        if len(data) > limits.max_bytes - len(output):
            raise ProtocolError("encoded byte limit")
        output.extend(data)

    def item(value, depth):
        nonlocal items
        items += 1
        if depth > limits.max_depth or items > limits.max_items:
            raise ProtocolError("codec depth/item limit")
        if type(value) is bool:
            put(b"\xf5" if value else b"\xf4")
        elif type(value) is int:
            put(head(0 if value >= 0 else 1, value if value >= 0 else -1 - value))
        elif type(value) is bytes:
            put(head(2, len(value)))
            put(value)
        elif type(value) is str:
            if len(value) > min(limits.max_string, limits.max_bytes):
                raise ProtocolError("string limit")
            try:
                data = value.encode("utf-8")
            except UnicodeError as error:
                raise ProtocolError("invalid UTF-8 scalar") from error
            if len(data) > limits.max_string:
                raise ProtocolError("string limit")
            put(head(3, len(data)))
            put(data)
        elif type(value) is list:
            if len(value) > limits.max_array:
                raise ProtocolError("array limit")
            put(head(4, len(value)))
            for child in value:
                item(child, depth + 1)
        elif type(value) is Float and value.width in (32, 64):
            try:
                data = struct.pack(">f" if value.width == 32 else ">d", value.value)
            except (OverflowError, struct.error) as error:
                raise ProtocolError("float out of range") from error
            if math.isnan(value.value):
                data = bytes.fromhex("7fc00000" if value.width == 32 else "7ff8000000000000")
            put((b"\xfa" if value.width == 32 else b"\xfb") + data)
        else:
            raise ProtocolError("unsupported CBOR value")

    item(value, 0)
    return bytes(output)


def decode(data, limits=Limits()):
    binary(data)
    if len(data) > limits.max_bytes:
        raise ProtocolError("input byte limit")
    offset = 0
    items = 0

    def take(size):
        nonlocal offset
        if size > len(data) - offset:
            raise ProtocolError("truncated CBOR")
        value = data[offset:offset + size]
        offset += size
        return value

    def item(depth):
        nonlocal items
        items += 1
        if depth > limits.max_depth or items > limits.max_items:
            raise ProtocolError("codec depth/item limit")
        first = take(1)[0]
        if first in (0xF4, 0xF5):
            return first == 0xF5
        if first in (0xFA, 0xFB):
            width = 32 if first == 0xFA else 64
            raw = take(width // 8)
            value = struct.unpack(">f" if width == 32 else ">d", raw)[0]
            if math.isnan(value) and raw != bytes.fromhex(
                    "7fc00000" if width == 32 else "7ff8000000000000"):
                raise ProtocolError("noncanonical NaN")
            return Float(width, value)
        major, tag = first >> 5, first & 31
        if major > 4 or tag > 27:
            raise ProtocolError("outside CBOR profile")
        number = tag if tag < 24 else int.from_bytes(take(1 << (tag - 24)), "big")
        if tag >= 24 and number < (24, 256, 65536, 4294967296)[tag - 24]:
            raise ProtocolError("nonminimal CBOR header")
        if major == 0:
            return number
        if major == 1:
            return -1 - number
        if major == 2:
            return take(number)
        if major == 3:
            if number > limits.max_string:
                raise ProtocolError("string limit")
            try:
                return take(number).decode("utf-8")
            except UnicodeError as error:
                raise ProtocolError("invalid UTF-8") from error
        if number > limits.max_array or number > len(data) - offset:
            raise ProtocolError("array limit or truncated array")
        return [item(depth + 1) for _ in range(number)]

    value = item(0)
    if offset != len(data):
        raise ProtocolError("trailing CBOR bytes")
    return value
