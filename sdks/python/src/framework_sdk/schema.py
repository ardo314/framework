"""Read-only canonical reflection with exact dependency fingerprints."""

from copy import deepcopy
import hashlib
import json

from . import _cbor as cbor
from .errors import ValueError


def _object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate reflection object key")
        result[key] = value
    return result


class Schemas:
    def __init__(self, rows):
        self._packages = {}
        self._rows = {}
        self._declarations = {}
        self._definitions = {}
        try:
            for package, fingerprint, data in (cbor.array(row, 3) for row in cbor.array(rows)):
                cbor.text(package)
                cbor.text(fingerprint)
                cbor.binary(data)
                expected = "sha256:" + hashlib.sha256(
                    b"framework-schema-sha256-v0.1\0" + data).hexdigest()
                if expected != fingerprint or package in self._packages:
                    raise ValueError("invalid or duplicate reflection fingerprint")
                schema = json.loads(data, object_pairs_hook=_object)
                if (schema["format"] != "framework-schema-ir-v0.1"
                        or schema["package"] != package):
                    raise ValueError("unsupported canonical schema identity")
                cbor.array(schema["declarations"])
                cbor.array(schema["dependencies"])
                self._packages[package] = (fingerprint, schema)
                self._rows[package] = (package, fingerprint, data)
                for declaration in schema["declarations"]:
                    type_id = cbor.text(declaration["id"])
                    cbor.text(declaration["name"])
                    if declaration["kind"] not in ("type", "component", "interface", "behaviour", "service", "system", "relationship"):
                        raise ValueError("unknown declaration kind")
                    for contract in cbor.array(declaration["implements"]):
                        cbor.text(contract)
                    cbor.array(declaration["members"])
                    if type_id != package + "/" + declaration["name"] or type_id in self._declarations:
                        raise ValueError("invalid declaration identity")
                    self._declarations[type_id] = declaration
                    if declaration["kind"] == "type" and (len(declaration["members"]) != 1 or declaration["members"][0]["name"] != declaration["name"] or declaration["implements"]):
                        raise ValueError("invalid type declaration")
                    names = set()
                    for member in declaration["members"]:
                        name = cbor.text(member["name"])
                        if name in names:
                            raise ValueError("duplicate member name")
                        names.add(name)
                        cbor.text(member["kind"])
                        if declaration["kind"] == "type" and member["kind"] not in ("record", "alias", "enum", "flags", "variant"):
                            raise ValueError("invalid type definition")
                        if member["kind"] in ("record", "alias", "enum", "flags", "variant"):
                            if declaration["kind"] != "type":
                                raise ValueError("value definitions belong at package scope")
                            key = type_id
                            if key in self._definitions:
                                raise ValueError("duplicate value identity")
                            self._definitions[key] = member
            for _, schema in self._packages.values():
                for dependency in schema["dependencies"]:
                    if self.fingerprint(dependency["package"]) != dependency["fingerprint"]:
                        raise ValueError("reflection dependency fingerprint mismatch")
        except (KeyError, TypeError, UnicodeError, json.JSONDecodeError, RecursionError) as error:
            raise ValueError("invalid reflection artifact") from error

    @property
    def packages(self):
        """Return detached metadata; callers cannot mutate the codec's schema context."""
        return {key: deepcopy(schema) for key, (_, schema) in self._packages.items()}

    def declaration(self, type_id):
        return deepcopy(self._declaration(type_id))

    def fingerprint(self, identity):
        if type(identity) is not str:
            raise ValueError("expected an exact schema identity")
        package = identity.split("/", 1)[0]
        try:
            return self._packages[package][0]
        except KeyError as error:
            raise ValueError("unknown exact schema package") from error

    def _declaration(self, type_id):
        try:
            return self._declarations[type_id]
        except (KeyError, TypeError) as error:
            raise ValueError("unknown exact declaration") from error

    def _definition(self, type_id):
        try:
            return self._definitions[type_id]
        except (KeyError, TypeError) as error:
            raise ValueError("unknown exact value type") from error

    def _component(self, type_id):
        declaration = self._declaration(type_id)
        if declaration["kind"] != "component":
            raise ValueError("expected a component declaration")
        return {"kind": "component", "fields": declaration["members"]}

    def _implements(self, concrete, expected):
        seen = set()
        todo = [concrete]
        while todo:
            current = todo.pop()
            if current == expected:
                return True
            if current not in seen:
                seen.add(current)
                todo.extend(self._declaration(current)["implements"])
        return False
