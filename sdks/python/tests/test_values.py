from dataclasses import dataclass
import hashlib
import json
import unittest

from framework_sdk import (
    Bindings, Entity, Named, ProtocolError, Schemas, Scope, Some, ValueBinding, ValueCodec, ValueError,
)
from framework_sdk import _cbor as cbor


def schemas(declarations=(), dependencies=()):
    data = json.dumps({"format": "framework-schema-ir-v0.1", "package": "t:p@1.0.0",
                       "declarations": declarations, "dependencies": dependencies}).encode()
    fingerprint = "sha256:" + hashlib.sha256(b"framework-schema-sha256-v0.1\0" + data).hexdigest()
    return Schemas([["t:p@1.0.0", fingerprint, data]])


def package_row(identity, dependencies=(), declarations=()):
    data = json.dumps({"format": "framework-schema-ir-v0.1", "package": identity,
                       "declarations": declarations, "dependencies": [
                           {"package": dep[0], "fingerprint": dep[1]} for dep in dependencies
                       ]}).encode()
    fingerprint = "sha256:" + hashlib.sha256(b"framework-schema-sha256-v0.1\0" + data).hexdigest()
    return identity, fingerprint, data


class PackageBindingsTests(unittest.TestCase):
    def test_shared_dependency_classes_and_reflection_in_diamond(self):
        leaf_id = "t:leaf@1.0.0"
        value_id = leaf_id + "/count"
        leaf_row = package_row(leaf_id, declarations=[{
            "id": value_id, "name": "count", "kind": "type", "implements": [],
            "members": [{"name": "count", "kind": "alias", "value": {"kind": "primitive", "value": "u64"}}]
        }])
        leaf = Bindings.for_package(leaf_row)

        @dataclass(frozen=True)
        class Count(ValueBinding):
            value: int

        leaf.register(Count, value_id, {})
        left_row = package_row("t:left@1.0.0", [leaf_row])
        right_row = package_row("t:right@1.0.0", [leaf_row])
        left = Bindings.for_package(left_row, (leaf,))
        right = Bindings.for_package(right_row, (leaf,))
        root_row = package_row("t:root@1.0.0", [left_row, right_row])
        root = Bindings.for_package(root_row, (left, right))

        self.assertEqual(len(root.schemas.packages), 4)
        self.assertIs(root.type_for(value_id), Count)
        self.assertIs(Count._bindings, leaf)
        self.assertIs(type(root._convert(Named(value_id, 7), True)), Count)
        self.assertEqual(root._convert(Count(7), False), Named(value_id, 7))
        self.assertEqual(Count.decode(ValueCodec(root.schemas, Scope(1)), b"\x07"), Count(7))

        with self.assertRaises(ValueError):
            Bindings.for_package(root_row, (left,))
        with self.assertRaises(ValueError):
            Bindings.for_package(leaf_row, (leaf,))

        other = Bindings.for_package(leaf_row)

        @dataclass(frozen=True)
        class OtherCount(ValueBinding):
            value: int

        other.register(OtherCount, value_id, {})
        with self.assertRaises(ValueError):
            Bindings.for_package(root_row, (left, Bindings.for_package(right_row, (other,))))

    def test_rejects_mismatched_dependency_fingerprints(self):
        with self.assertRaises(ValueError):
            Bindings.for_package(())
        leaf = package_row("t:leaf@1.0.0")
        alternate = package_row("t:leaf@1.0.0", declarations=[{
            "id": "t:leaf@1.0.0/camera", "name": "camera", "kind": "interface",
            "implements": [], "members": []
        }])
        left = package_row("t:left@1.0.0", [leaf])
        right = package_row("t:right@1.0.0", [alternate])
        with self.assertRaises(ValueError):
            Bindings.for_package(left, (Bindings.for_package(alternate),))
        with self.assertRaises(ValueError):
            Bindings.for_package(package_row("t:root@1.0.0", [left, right]), (
                Bindings.for_package(left, (Bindings.for_package(leaf),)),
                Bindings.for_package(right, (Bindings.for_package(alternate),)),
            ))


class CborTests(unittest.TestCase):
    def test_exact_envelope_fixture(self):
        value = [1, 0, 1, [1], 4, b"\x80"]
        self.assertEqual(cbor.encode(value).hex(), "860100018101044180")
        self.assertEqual(cbor.decode(bytes.fromhex("860100018101044180")), value)

    def test_rejects_malformed_and_noncanonical(self):
        for data in (b"", b"\x18\x00", b"\x9f\xff", b"\xa0", b"\xf6", b"\xc0\x00",
                     b"\x00\x00", b"\x61\xff", b"\x9b" + b"\xff" * 8,
                     bytes.fromhex("faffc00000"), b"\xf9\x3c\x00"):
            with self.subTest(data=data), self.assertRaises(ProtocolError):
                cbor.decode(data)

    def test_bounds_apply_on_both_paths(self):
        for value, limits in (([[[]]], cbor.Limits(max_depth=1)),
                              ([1, 2], cbor.Limits(max_array=1)),
                              ([1, 2], cbor.Limits(max_items=2)),
                              ("abcd", cbor.Limits(max_string=3)),
                              (b"abcd", cbor.Limits(max_bytes=3))):
            encoded = cbor.encode(value)
            with self.subTest(value=value):
                with self.assertRaises(ProtocolError):
                    cbor.encode(value, limits)
                with self.assertRaises(ProtocolError):
                    cbor.decode(encoded, limits)


class ValuesTests(unittest.TestCase):
    def setUp(self):
        self.scope = Scope(1)
        self.codec = ValueCodec(schemas(), self.scope)

    def test_integer_widths_and_bool_are_strict(self):
        for name, value in (("u8", 256), ("u64", -1), ("s8", 128), ("u8", True)):
            ty = {"kind": "primitive", "value": name}
            with self.subTest(name=name, value=value):
                with self.assertRaises(ValueError):
                    self.codec.encode(ty, value)
                with self.assertRaises(ValueError):
                    self.codec.decode(ty, cbor.encode(value))

    def test_option_arms_and_foreign_references(self):
        ty = {"kind": "option", "value": {"kind": "option", "value": {"kind": "tuple", "value": []}}}
        for value, expected in ((None, "80"), (Some(None), "8180"), (Some(Some(())), "818180")):
            self.assertEqual(self.codec.encode(ty, value).hex(), expected)
            self.assertEqual(self.codec.decode(ty, bytes.fromhex(expected)), value)
        entity_ty = {"kind": "primitive", "value": "entity-ref"}
        for scope in (Scope(1), Scope(2)):
            with self.assertRaises(ValueError):
                self.codec.encode(entity_ty, Entity(scope, 1))

    def test_nominal_identity_and_schema_copies(self):
        definition = {"name": "count", "kind": "alias", "value": {"kind": "primitive", "value": "u64"}}
        registry = schemas([{"id": "t:p@1.0.0/count", "name": "count", "kind": "type",
                             "implements": [], "members": [definition]}])
        codec = ValueCodec(registry, self.scope)
        ty = {"kind": "named", "value": "t:p@1.0.0/count"}
        self.assertEqual(codec.decode(ty, b"\x07"), Named(ty["value"], 7))
        for value in (7, Named("t:p@2.0.0/count", 7)):
            with self.assertRaises(ValueError):
                codec.encode(ty, value)
        registry.packages["t:p@1.0.0"]["declarations"].clear()
        self.assertEqual(codec.encode(ty, Named(ty["value"], 7)), b"\x07")

    def test_reflection_rejects_wrong_fingerprint_and_missing_dependency(self):
        with self.assertRaises(ValueError):
            Schemas([["t:p@1.0.0", "sha256:" + "0" * 64, b"{}"]])
        with self.assertRaises(ValueError):
            schemas(dependencies=[{"package": "missing:p@1.0.0", "fingerprint": "sha256:missing"}])

    def test_schema_recursion_is_bounded(self):
        ty = {"kind": "option"}
        ty["value"] = ty
        value = None
        for _ in range(40):
            value = Some(value)
        with self.assertRaises(ValueError):
            self.codec.encode(ty, value)

    def test_float_width_char_record_and_flags_validation(self):
        with self.assertRaises(ValueError):
            self.codec.decode({"kind": "primitive", "value": "f32"}, bytes.fromhex("fb3ff0000000000000"))
        with self.assertRaises(ValueError):
            self.codec.encode({"kind": "primitive", "value": "char"}, "two")
        with self.assertRaises(ValueError):
            self.codec.encode({"kind": "record", "fields": []}, {"unknown": 1})
        ty = {"kind": "flags", "cases": ["a", "b"]}
        for value in ([1, 0], [1, 1], [2]):
            with self.subTest(value=value), self.assertRaises(ValueError):
                self.codec.decode(ty, cbor.encode(value))

    def test_reflection_rejects_malformed_structures(self):
        for value in (None, [], {"format": "framework-schema-ir-v0.1", "package": "t:p@1.0.0",
                                "dependencies": [], "declarations": [None]}):
            data = json.dumps(value).encode()
            fingerprint = "sha256:" + hashlib.sha256(b"framework-schema-sha256-v0.1\0" + data).hexdigest()
            with self.subTest(value=value), self.assertRaises(ValueError):
                Schemas([["t:p@1.0.0", fingerprint, data]])


if __name__ == "__main__":
    unittest.main()
