"""Independent stdlib fixture encoder and restricted CBOR structural decoder.

This verifies the shared value mappings; it is not the public Python SDK.
Run from any directory: python sdks/python/tests/fixtures/encoding/check.py
"""
import json
import math
import struct
from pathlib import Path

FIXTURES = json.loads(Path(__file__).with_name("vectors.json").read_text(encoding="utf-8"))


def wire(node, definition=None, packed=False):
    tag, value = next(iter(node.items()))
    if tag == "named":
        return wire(value["value"], FIXTURES["definitions"][value["id"]])
    if tag in ("u8", "u16", "u32", "u64", "s8", "s16", "s32", "s64", "entity"):
        number = int(value)
        if tag != "entity":
            width = int(tag[1:])
            lower = 0 if tag[0] == "u" else -(1 << (width - 1))
            upper = (1 << width) - 1 if tag[0] == "u" else (1 << (width - 1)) - 1
            assert lower <= number <= upper
        return ("uint", number) if number >= 0 else ("negative", -1 - number)
    if tag in ("f32", "f64"):
        data = bytes.fromhex(value)
        number = struct.unpack(">f" if tag == "f32" else ">d", data)[0]
        if math.isnan(number):
            data = bytes.fromhex("7fc00000" if tag == "f32" else "7ff8000000000000")
        return tag, data
    if tag == "bool":
        return "bool", value
    if tag in ("char", "string", "service"):
        if tag == "char":
            assert len(value) == 1 and not 0xD800 <= ord(value) <= 0xDFFF
        return "text", value
    if tag in ("bytes", "blob"):
        return "bytes", bytes.fromhex(value)
    if tag == "list" and packed:
        return "bytes", bytes(int(v["u8"]) for v in value)
    if tag in ("list", "tuple"):
        return "array", [wire(v) for v in value]
    if tag == "option":
        return "array", [] if value is None else [wire(value)]
    if tag in ("result", "variant"):
        index = (0 if value["ok"] else 1) if tag == "result" else definition["variant"].index(value["case"])
        return "array", [("uint", index)] + ([] if value["payload"] is None else [wire(value["payload"])])
    if tag == "enum":
        return "uint", definition["enum"].index(value)
    if tag == "flags":
        return "array", [("uint", i) for i in sorted(definition["flags"].index(v) for v in value)]
    if tag == "record":
        return "array", [wire(value[name]) for name in definition["record"]]
    if tag == "behaviour":
        return "array", [("uint", int(value["entity"])), ("text", value["type"])]
    raise ValueError(f"unknown fixture node: {tag}")


def header(major, value):
    if value < 24:
        return bytes([(major << 5) | value])
    for additional, width in ((24, 1), (25, 2), (26, 4), (27, 8)):
        if value < 1 << (8 * width):
            return bytes([(major << 5) | additional]) + value.to_bytes(width, "big")
    raise ValueError("integer out of range")


def encode(node):
    tag, value = node
    if tag in ("uint", "negative"):
        return header(0 if tag == "uint" else 1, value)
    if tag == "bool":
        return b"\xf5" if value else b"\xf4"
    if tag in ("f32", "f64"):
        return (b"\xfa" if tag == "f32" else b"\xfb") + value
    if tag == "text":
        data = value.encode("utf-8")
        return header(3, len(data)) + data
    if tag == "bytes":
        return header(2, len(value)) + value
    if tag == "array":
        return header(4, len(value)) + b"".join(encode(v) for v in value)
    raise ValueError(tag)


def decode(data):
    offset = 0

    def take(size):
        nonlocal offset
        if size > len(data) - offset:
            raise ValueError("truncated")
        result = data[offset:offset + size]
        offset += size
        return result

    def item(depth=0):
        if depth > 128:
            raise ValueError("depth")
        first = take(1)[0]
        if first in (0xF4, 0xF5):
            return "bool", first == 0xF5
        if first in (0xFA, 0xFB):
            return ("f32", take(4)) if first == 0xFA else ("f64", take(8))
        major, additional = first >> 5, first & 31
        if major not in (0, 1, 2, 3, 4) or additional > 27:
            raise ValueError("outside profile")
        number = additional if additional < 24 else int.from_bytes(take(1 << (additional - 24)), "big")
        if additional >= 24 and number < (24, 256, 65536, 4294967296)[additional - 24]:
            raise ValueError("nonminimal")
        if major in (0, 1):
            return ("uint" if major == 0 else "negative"), number
        if major == 2:
            return "bytes", take(number)
        if major == 3:
            return "text", take(number).decode("utf-8")
        if number > len(data) - offset:
            raise ValueError("truncated array")
        return "array", [item(depth + 1) for _ in range(number)]

    value = item()
    if offset != len(data):
        raise ValueError("trailing bytes")
    return value


for vector in FIXTURES["vectors"]:
    expected = bytes.fromhex(vector["hex"])
    logical = wire(vector["value"], packed=vector["field"] == "bytes")
    assert encode(logical) == expected, vector["name"]
    assert decode(expected) == logical, vector["name"]
print(f"Python: {len(FIXTURES['vectors'])} shared encoding vectors passed")
