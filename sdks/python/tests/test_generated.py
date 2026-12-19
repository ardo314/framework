"""Exercise freshly generated compiler output against fixtures and the runtime."""

import dataclasses
import importlib.util
import importlib.resources
import json
import math
import os
from pathlib import Path
import sys
import typing
import unittest

from framework_sdk import (
    Behaviour, Blob, Capability, Client, Entity, Named, ProtocolError, RemoteError, Result, Service,
    Scope, Some, ValueBinding, ValueCodec, ValueError,
)
from test_runtime import ROOT, TOKEN, URL, fixture_value

DIRECTORY = os.environ.get("FRAMEWORK_BINDINGS_DIR")
generated = None
stale = None
if DIRECTORY:
    def load(name):
        spec = importlib.util.spec_from_file_location(f"framework_{name}_test", Path(DIRECTORY) / f"{name}.py")
        module = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = module
        spec.loader.exec_module(module)
        return module
    generated = load("generated")
    stale = load("stale")


@unittest.skipUnless(generated, "run tests/run_conformance.py to compile fresh bindings")
class GeneratedValuesTests(unittest.TestCase):
    def setUp(self):
        self.scope = Scope(1)
        self.codec = ValueCodec(generated.SCHEMAS, self.scope)
        self.types = generated.test_bindings_v1_0_0

    def test_independent_package_transitive_value_identity(self):
        sys.path.insert(0, DIRECTORY)
        try:
            import demo_types
            import demo_api
            import demo_device
            reading = demo_types.reading.Reading
            device = demo_device.simulated_sensor
            self.assertIs(demo_api.linked.demo_types_v1_0_0.reading.Reading, reading)
            self.assertIs(demo_device.linked.demo_types_v1_0_0.reading.Reading, reading)
            self.assertIs(typing.get_type_hints(device.Implementation.read)["return"], reading)
            self.assertIs(device.Client._bindings.type_for(reading.TYPE_ID), reading)
            self.assertEqual(len(demo_device.SCHEMAS.packages), 3)
            self.assertIs(type(device.Client._bindings._convert(Named(reading.TYPE_ID, {"value": 7}), True)), reading)
        finally:
            sys.path.remove(DIRECTORY)

    def test_all_shared_vectors_through_generated_component_and_named_types(self):
        fixtures = json.loads((ROOT / "sdks/python/tests/fixtures/encoding/vectors.json").read_text(encoding="utf-8"))
        fields = generated.SCHEMAS.declaration("t:e@1.0.0/vectors")["members"]
        descriptors = {field["name"]: field["value"] for field in fields}
        baseline = {}
        for vector in fixtures["vectors"]:
            baseline.setdefault(vector["field"], fixture_value(vector["value"], self.scope))
        component = generated.t_e_v1_0_0.vectors.Value
        for vector in fixtures["vectors"]:
            with self.subTest(vector=vector["name"]):
                values = dict(baseline)
                values[vector["field"]] = fixture_value(vector["value"], self.scope)
                typed = component.from_dynamic(values)
                encoded = typed.encode(self.codec)
                self.assertEqual(encoded, self.codec.encode_component(component.TYPE_ID, values))
                decoded = component.decode(self.codec, encoded)
                self.assertEqual(decoded.encode(self.codec), encoded)
                payload = decoded.to_dynamic()[vector["field"]]
                self.assertEqual(self.codec.encode(descriptors[vector["field"]], payload).hex(), vector["hex"])
                if descriptors[vector["field"]]["kind"] == "named":
                    binding = generated._BINDINGS.type_for(descriptors[vector["field"]]["value"])
                    nominal = binding.from_dynamic(values[vector["field"]])
                    self.assertEqual(nominal.encode(self.codec).hex(), vector["hex"])
                    self.assertEqual(binding.decode(self.codec, bytes.fromhex(vector["hex"])).encode(self.codec), nominal.encode(self.codec))

    def test_annotations_keywords_fields_and_empty_components(self):
        self.assertTrue(importlib.resources.files("framework_sdk").joinpath("py.typed").is_file())
        # Evaluate every annotation after all namespaces exist, including forward references.
        for cls in generated._BINDINGS._classes.values():
            self.assertTrue(dataclasses.is_dataclass(cls))
            self.assertTrue(issubclass(cls, ValueBinding))
            hints = typing.get_type_hints(cls)
            for field in dataclasses.fields(cls):
                self.assertIn(field.name, hints)
        names = generated.test_python_v1_0_0
        self.assertEqual(names.none.None_(value=7).encode(self.codec), b"\x07")
        self.assertEqual(names.true.True_(value=True).encode(self.codec), b"\xf5")
        self.assertEqual(names.false.False_(value=False).encode(self.codec), b"\xf4")
        record = names.value_record.ValueRecord(from_="ok", from_value=2, self_=3, cls_=4)
        value = names.methods.Value(from_=record, get_2=1, set_2=2, remove_2=3,
                                    encode_2=4, to_dynamic_2=5, from_dynamic_2=6, decode_2=7, query_2=8)
        self.assertEqual(type(value).decode(self.codec, value.encode(self.codec)), value)
        self.assertEqual(names.empty.Value().encode(self.codec), b"\x80")
        self.assertEqual(names.byte_list.ByteList(value=[names.byte.Byte(value=2)]).encode(self.codec), b"\x81\x02")
        with self.assertRaises((ValueError, ProtocolError)):
            names.byte_list.ByteList(value=b"\x02").encode(self.codec)

    def test_nominal_aliases_variants_options_results_and_float_widths(self):
        point = self.types.point.Point(x=-0.0, y=math.inf)
        self.assertEqual(point.to_dynamic(), Named(point.TYPE_ID, {"x": -0.0, "y": math.inf}))
        decoded = type(point).decode(self.codec, point.encode(self.codec))
        self.assertLess(math.copysign(1, decoded.x), 0)
        payload = self.types.payload.Payload(case="sample", value=point)
        self.assertEqual(type(payload).decode(self.codec, payload.encode(self.codec)), payload)
        sdk = generated.test_sdk_v1_0_0
        unit = sdk.tuple_result.TupleResult(value=Result(True, ()))
        self.assertEqual(unit.encode(self.codec), bytes.fromhex("820080"))
        self.assertEqual(sdk.absent_result.AbsentResult(value=Result(True)).encode(self.codec), bytes.fromhex("8100"))
        for value in (self.types.payload.Payload(case="sample", value=self.types.distance.Distance(value=1.0)),
                      self.types.distance.Distance(value=True), self.types.mode.Mode(value="unknown"),
                      self.types.features.Features(value=frozenset({"unknown"}))):
            with self.subTest(value=value), self.assertRaises((ValueError, ProtocolError)):
                value.encode(self.codec)
        with self.assertRaises(ValueError):
            self.types.distance.Distance.from_dynamic(Named(sdk.count.Count.TYPE_ID, 1))
        for value in (None, Some(None), Some(Some(()))):
            # Generic containers retain every arm while walking generated dataclasses.
            self.assertEqual(generated._BINDINGS._convert(value, True), value)

    def test_cross_package_references_foreign_worlds_and_stream_rejection(self):
        bindings = generated.test_bindings_v1_0_0
        point = self.types.point.Point(x=1.0, y=2.0)
        value = bindings.state.Value(
            position=point, distance=self.types.distance.Distance(value=3.0), names=self.types.names.Names(value=["a"]),
            handle=self.types.handle.Handle(target=Entity(self.scope, 99)), entity=Entity(self.scope, 99),
            data=Blob(self.scope, b"key"),
            sensor=Behaviour(Entity(self.scope, 99), bindings.simulated.TYPE_ID),
            service=Service(self.scope, bindings.recorder.TYPE_ID))
        self.assertEqual(type(value).decode(self.codec, value.encode(self.codec)), value)
        with self.assertRaises(ValueError):
            value.encode(ValueCodec(generated.SCHEMAS, Scope(1)))
        with self.assertRaises(ValueError):
            self.types.readings.Readings(value=1).encode(self.codec)
        linked = generated.demo_types_v1_0_0.reading.Reading(value=7)
        self.assertEqual(type(linked).decode(self.codec, linked.encode(self.codec)), linked)
        nested = generated.test_python_v1_0_0.linked.Linked(reading=linked)
        self.assertEqual(type(nested).decode(self.codec, nested.encode(self.codec)), nested)

    def test_conversion_is_bounded_for_cyclic_application_values(self):
        values = []
        values.append(values)
        with self.assertRaises(ValueError):
            self.types.names.Names(value=values).to_dynamic()
        with self.assertRaises(ValueError):
            self.types.names.Names(value=["a"] * 4097).to_dynamic()


@unittest.skipUnless(generated and URL, "run tests/run_conformance.py for generated runtime contract tests")
class GeneratedRuntimeTests(unittest.IsolatedAsyncioTestCase):
    async def test_typed_components_keep_revisions_and_reject_wrong_fingerprints(self):
        async with await Client.connect(URL, TOKEN) as client:
            world = await client.world(1)
            counter = generated.test_sdk_v1_0_0.counter.Value
            entity = await world.create_entity()
            before = await counter.get(world, entity)
            self.assertIsNone(before.value)
            await counter(value=9007199254740993).set(world, entity, expected=before.revision)
            read = await counter.get(world, entity)
            self.assertEqual(read.value, counter(value=9007199254740993))
            await counter(value=7).set(world, entity, expected=read.revision)
            with self.assertRaises(RemoteError) as error:
                await counter(value=8).set(world, entity, expected=read.revision)
            self.assertEqual(error.exception.code, "revision_conflict")
            self.assertTrue(await counter.remove(world, entity))
            self.assertFalse(await counter.remove(world, entity))
            wrong = stale.test_sdk_v1_0_0.counter.Value
            with self.assertRaises(ValueError):
                await wrong(value=9).set(world, entity)
            self.assertIsNone((await counter.get(world, entity)).value)

    async def test_generated_local_contracts_allow_write_without_read(self):
        async with await Client.connect(URL, TOKEN, [Capability.WRITE]) as client:
            with self.assertRaises(RemoteError):
                await client.world(1)
            world = client.world_with_schemas(1, generated.SCHEMAS)
            entity = await world.create_entity()
            await generated.test_sdk_v1_0_0.counter.Value(value=7).set(world, entity)
            with self.assertRaises(RemoteError):
                await generated.test_sdk_v1_0_0.counter.Value.get(world, entity)
            async with await Client.connect(URL, TOKEN) as reader:
                read_world = await reader.world(1)
                read = await generated.test_sdk_v1_0_0.counter.Value.get(read_world, read_world.entity(entity.id))
                self.assertEqual(read.value.value, 7)
            # Local contracts are not authority: the server rejects an exact-ID
            # contract with a stale fingerprint before modifying any component.
            wrong_world = client.world_with_schemas(1, stale.SCHEMAS)
            with self.assertRaises(RemoteError) as error:
                await stale.test_sdk_v1_0_0.counter.Value(value=8).set(wrong_world, entity)
            self.assertEqual(error.exception.code, "fingerprint_mismatch")


if __name__ == "__main__":
    unittest.main()
