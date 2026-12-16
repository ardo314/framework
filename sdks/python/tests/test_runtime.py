"""Independent Python process exercises the actual Rust runtime and shared vectors."""

import asyncio
import json
import math
import os
from pathlib import Path
import struct
import unittest

from framework_sdk import (
    Behaviour, Blob, Capability, Client, ClosedError, Entity, Named, RemoteError,
    ProtocolError, Result, Service, Some, ValueError, Variant,
)

URL = os.environ.get("FRAMEWORK_TEST_URL")
TOKEN = "python-conformance-native-credential-000001"
READ_TOKEN = "python-conformance-read-credential-0000001"
COUNTER = "test:sdk@1.0.0/counter"
ROOT = Path(__file__).resolve().parents[3]


def fixture_value(node, scope):
    tag, value = next(iter(node.items()))
    if tag in ("u8", "u16", "u32", "u64", "s8", "s16", "s32", "s64"):
        return int(value)
    if tag in ("bool", "char", "string", "enum"):
        return value
    if tag in ("f32", "f64"):
        return struct.unpack(">f" if tag == "f32" else ">d", bytes.fromhex(value))[0]
    if tag == "named":
        return Named(value["id"], fixture_value(value["value"], scope))
    if tag == "record":
        return {key: fixture_value(v, scope) for key, v in value.items()}
    if tag == "flags":
        return frozenset(value)
    if tag == "variant":
        return Variant(value["case"], None if value["payload"] is None else fixture_value(value["payload"], scope))
    if tag == "result":
        return Result(value["ok"], None if value["payload"] is None else fixture_value(value["payload"], scope))
    if tag == "option":
        return None if value is None else Some(fixture_value(value, scope))
    if tag in ("tuple", "list"):
        values = [fixture_value(v, scope) for v in value]
        return tuple(values) if tag == "tuple" else values
    if tag == "bytes":
        return bytes.fromhex(value)
    if tag == "entity":
        return Entity(scope, int(value))
    if tag == "blob":
        return Blob(scope, bytes.fromhex(value))
    if tag == "behaviour":
        return Behaviour(Entity(scope, int(value["entity"])), value["type"])
    if tag == "service":
        return Service(scope, value)
    raise AssertionError(tag)


@unittest.skipUnless(URL, "run tests/run_conformance.py for runtime contract tests")
class RuntimeTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.client = await Client.connect(URL, TOKEN)
        self.addAsyncCleanup(self.client.close)
        self.world = await self.client.world(1)

    async def test_shared_vectors_use_reflected_schema_and_independent_codec(self):
        fixtures = json.loads((ROOT / "sdks/python/tests/fixtures/encoding/vectors.json").read_text(encoding="utf-8"))
        fields = {f["name"]: f["value"] for f in self.world.schemas.declaration("t:e@1.0.0/vectors")["members"]}
        for vector in fixtures["vectors"]:
            with self.subTest(vector=vector["name"]):
                ty = fields[vector["field"]]
                value = fixture_value(vector["value"], self.world.codec.scope)
                expected = bytes.fromhex(vector["hex"])
                self.assertEqual(self.world.codec.encode(ty, value), expected)
                decoded = self.world.codec.decode(ty, expected)
                self.assertEqual(self.world.codec.encode(ty, decoded), expected)
                if type(value) is float and math.isnan(value):
                    self.assertTrue(math.isnan(decoded))
                elif vector["name"] == "byte-list-normalization":
                    self.assertEqual(decoded, bytes(value))
                else:
                    self.assertEqual(decoded, value)
                for end in range(len(expected)):
                    with self.assertRaises((ValueError, ProtocolError)):
                        self.world.codec.decode(ty, expected[:end])

    async def test_components_revisions_concurrent_operations_and_isolation(self):
        entity = await self.world.create_entity()
        absent = await self.world.get_component(entity, COUNTER)
        self.assertIsNone(absent.value)
        await self.world.set_component(entity, COUNTER, {"value": 9007199254740993}, expected=absent.revision)
        read = await self.world.get_component(entity, COUNTER)
        self.assertEqual(read.value, {"value": 9007199254740993})
        await self.world.set_component(entity, COUNTER, {"value": 7}, expected=read.revision)
        with self.assertRaises(RemoteError) as error:
            await self.world.set_component(entity, COUNTER, {"value": 8}, expected=read.revision)
        self.assertEqual(error.exception.code, "revision_conflict")
        self.assertEqual((await self.world.get_component(entity, COUNTER)).value, {"value": 7})
        entities = await asyncio.gather(*(self.world.create_entity() for _ in range(12)))
        self.assertEqual(len({e.id for e in entities}), 12)
        await asyncio.gather(*(self.world.set_component(e, COUNTER, {"value": i}) for i, e in enumerate(entities)))
        results = await asyncio.gather(*(self.world.get_component(e, COUNTER) for e in entities))
        self.assertEqual([r.value["value"] for r in results], list(range(12)))
        other = await self.client.world(2)
        self.assertEqual((await other.get_component(other.entity(1), COUNTER)).value, {"value": 42})
        with self.assertRaises(ValueError):
            await other.get_component(entity, COUNTER)
        with self.assertRaises(ValueError):
            await self.world.set_component(entities[0], COUNTER, {"value": 8}, expected=read.revision)
        self.assertTrue(await self.world.remove_component(entity, COUNTER))
        self.assertFalse(await self.world.remove_component(entity, COUNTER))
        await self.world.delete_entity(entity)

    async def test_capabilities_reconnect_and_closed_handles(self):
        async with await Client.connect(URL, READ_TOKEN) as read_only:
            self.assertEqual(read_only.capabilities, {Capability.READ})
            self.assertEqual(read_only.worlds, (1,))
            world = await read_only.world(1)
            with self.assertRaises(RemoteError) as error:
                await world.create_entity()
            self.assertEqual(error.exception.code, "forbidden")
            with self.assertRaises(ValueError):
                await read_only.world(2)
        old_entity = self.world.entity(1)
        revision = (await self.world.get_component(old_entity, COUNTER)).revision
        await self.client.close()
        with self.assertRaises(ClosedError):
            await self.world.get_component(old_entity, COUNTER)
        async with await Client.connect(URL, TOKEN) as new:
            world = await new.world(1)
            with self.assertRaises(ValueError):
                await world.get_component(old_entity, COUNTER)
            with self.assertRaises(ValueError):
                await world.set_component(world.entity(1), COUNTER, {"value": 2}, expected=revision)

    async def test_z_python_write_observed_by_fixture_sdk(self):
        # Host checks this through the fixture owner after the Python suite exits.
        entity = self.world.entity(1)
        self.assertEqual((await self.world.get_component(entity, COUNTER)).value, {"value": 42})
        await self.world.set_component(entity, COUNTER, {"value": 18446744073709551615})


if __name__ == "__main__":
    unittest.main()
