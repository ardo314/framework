"""Reject malformed world replies before exposing partial or wrongly scoped results."""

from framework_sdk import EntityFilter, Presence, ProtocolError, ValueError
from framework_sdk import _cbor as cbor
from test_peer import PeerFixture, reply
from test_values import schemas

COUNTER = "t:p@1.0.0/counter"


def contracts():
    return schemas([{"id": COUNTER, "name": "counter", "kind": "component", "implements": [],
                     "members": [{"name": "value", "kind": "field",
                                  "value": {"kind": "primitive", "value": "u64"}}]}])


class WorldPeerTests(PeerFixture):
    async def test_query_reply_columns_cells_and_root_identities_are_validated(self):
        for fault in ("columns", "fingerprint", "cells", "option", "duplicate", "descending", "zero", "bool", "payload"):
            with self.subTest(fault=fault):
                async def handler(socket):
                    request = cbor.decode(await socket.recv())
                    self.assertEqual(request[4], 9)
                    body = cbor.decode(request[5])
                    columns = body[1]
                    rows = [[1, [[b"\x81\x07"]]]]
                    if fault == "columns":
                        columns = []
                    elif fault == "fingerprint":
                        columns[0][1] = "sha256:wrong"
                    elif fault == "cells":
                        rows[0][1] = []
                    elif fault == "option":
                        rows[0][1] = [[b"\x81\x07", b"\x81\x07"]]
                    elif fault == "duplicate":
                        rows.append(rows[0])
                    elif fault == "descending":
                        rows = [[2, [[]]], [1, [[]]]]
                    elif fault == "zero":
                        rows[0][0] = 0
                    elif fault == "bool":
                        rows[0][0] = True
                    elif fault == "payload":
                        rows[0][1] = [[b"\x81"]]
                    await socket.send(reply(request, [columns, rows]))
                    await socket.wait_closed()
                client = await self.client(handler)
                world = client.world_with_schemas(1, contracts())
                with self.assertRaises((ProtocolError, ValueError)):
                    await world.query(project=(COUNTER,))
                await client.close()

    async def test_world_diagnostic_and_lifecycle_shapes_are_validated(self):
        for operation, response, invoke in (
            (18, [[1, "r", 1], [1, "r", 1]], lambda w: w.relationships()),
            (18, [[0, "r", 1]], lambda w: w.relationships()),
            (19, [[[2, "b", 1]], [], [], []], lambda w: w.instances(w.entity(1))),
            (19, [[], [["service", 0]], [], []], lambda w: w.instances()),
            (19, [[], [], [], [[1, "unexpected"]]], lambda w: w.instances()),
            (16, [3, 1], lambda w: w.lifecycle()),
            (16, [True, 1], lambda w: w.lifecycle()),
        ):
            with self.subTest(operation=operation, response=response):
                async def handler(socket):
                    request = cbor.decode(await socket.recv())
                    self.assertEqual(request[4], operation)
                    await socket.send(reply(request, response))
                    await socket.wait_closed()
                client = await self.client(handler)
                world = client.world_with_schemas(1, contracts())
                with self.assertRaises(ProtocolError):
                    await invoke(world)
                await client.close()

    async def test_failed_reflection_refresh_preserves_schema_and_reference_context(self):
        async def handler(socket):
            request = cbor.decode(await socket.recv())
            self.assertEqual(request[4], 2)
            await socket.send(reply(request, [["t:p@1.0.0", "sha256:wrong", b"{}"]]))
            await socket.wait_closed()
        client = await self.client(handler)
        world = client.world_with_schemas(1, contracts())
        before, codec, entity = world.schemas, world.codec, world.entity(1)
        with self.assertRaises(ValueError):
            await world.refresh_schemas()
        self.assertIs(world.schemas, before)
        self.assertIs(world.codec, codec)
        self.assertEqual(world.entity(1), entity)

    async def test_invalid_requests_fail_before_sending(self):
        received = []
        async def handler(socket):
            async for data in socket:
                received.append(data)
        client = await self.client(handler)
        world = client.world_with_schemas(1, contracts())
        for operation in (lambda: world.query(project="not-a-sequence"),
                          lambda: world.query(filter=EntityFilter(all=(Presence(0, COUNTER),))),
                          lambda: world.lifecycle(1), lambda: world.install_schemas("source")):
            with self.assertRaises(ValueError):
                await operation()
        with self.assertRaises(ValueError):
            EntityFilter(entities=[world.entity(1)] * 4097)
        await client.close()
        self.assertEqual(received, [])
