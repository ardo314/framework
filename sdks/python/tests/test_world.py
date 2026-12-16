"""Python world operations against the authoritative Rust runtime."""

import asyncio
import unittest

from framework_sdk import (
    Availability, Capability, Client, EntityFilter, LifecycleAction,
    PluginState, Presence, RelationshipMatch, RelationshipStep, RemoteError,
    ValueError, WorldState,
)
from test_generated import generated, stale
from test_runtime import COUNTER, READ_TOKEN, TOKEN, URL

PREFIX = "test:python-world@1.0.0/"
PARENT = PREFIX + "parent"
SYSTEM = PREFIX + "processing"
DEVICE = "test:sdk@1.0.0/device"
BASE = "test:sdk@1.0.0/base"
WORKER = "test:sdk@1.0.0/worker"
LABEL = PREFIX + "label"


@unittest.skipUnless(URL and generated, "run tests/run_conformance.py for world/query acceptance")
class WorldTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.client = await Client.connect(URL, TOKEN)
        self.addAsyncCleanup(self.client.close)
        self.world = await self.client.world(1)

    async def entities(self, count):
        result = []
        for offset in range(0, count, 16):
            result.extend(await asyncio.gather(*(self.world.create_entity() for _ in range(min(16, count - offset)))))
        async def cleanup():
            if not self.client._closed:
                for offset in range(0, len(result), 16):
                    await asyncio.gather(*(self.world.delete_entity(e) for e in result[offset:offset + 16]))
        self.addAsyncCleanup(cleanup)
        return result

    async def test_query_filters_typed_optional_cells_duplicates_and_detached_reads(self):
        a, b, c = await self.entities(3)
        dead = await self.world.create_entity()
        await self.world.delete_entity(dead)
        counter = generated.test_sdk_v1_0_0.counter.Value
        label = generated.test_python_world_v1_0_0.label.Value
        await counter(value=7).set(self.world, a)
        await counter(value=9).set(self.world, c)
        await label(text="b").set(self.world, b)
        await label(text="c").set(self.world, c)
        await self.world.attach_behaviour(a, DEVICE)
        await self.world.attach_behaviour(b, DEVICE)
        roots = EntityFilter(entities=(c, a, b, a, dead))
        result = await self.world.query(filter=roots, project=(counter, LABEL, counter))
        self.assertEqual([r.entity for r in result.rows], [a, b, c])
        self.assertEqual([column.type_id for column in result.columns], [COUNTER, LABEL, COUNTER])
        self.assertEqual([r.components for r in result.rows], [
            (counter(value=7), None, counter(value=7)),
            (None, {"text": "b"}, None),
            (counter(value=9), {"text": "c"}, counter(value=9)),
        ])
        typed = await counter.query(self.world, filter=roots)
        self.assertEqual([r.components for r in typed.rows], [(counter(value=7),), (None,), (counter(value=9),)])
        all_both = EntityFilter(all=(Presence.component(COUNTER), Presence.component(LABEL)), entities=(a, b, c))
        self.assertEqual([r.entity for r in (await self.world.query(filter=all_both)).rows], [c])
        available_independent = EntityFilter(all=(Presence.interface(BASE),), entities=(a, b, c))
        self.assertEqual([r.entity for r in (await self.world.query(filter=available_independent)).rows], [a, b])
        any_without_device = EntityFilter(any=(Presence.component(LABEL), Presence.component(COUNTER)),
                                         none=(Presence.behaviour(DEVICE),), entities=(a, b, c))
        self.assertEqual([r.entity for r in (await self.world.query(filter=any_without_device)).rows], [c])
        self.assertEqual((await self.world.query(filter=EntityFilter(entities=()), project=(counter,))).rows, ())
        await counter(value=11).set(self.world, a)
        self.assertEqual(result.rows[0].components[0].value, 7)
        self.assertEqual((await counter.query(self.world, filter=EntityFilter(entities=(a,)))).rows[0].components[0].value, 11)

    async def test_relationship_paths_exact_hops_incoming_cycles_and_deletion(self):
        a, b, c, d = await self.entities(4)
        for source, target in ((a, b), (a, c), (b, d), (c, d), (d, a)):
            self.assertTrue(await self.world.add_relationship(source, PARENT, target))
            self.assertFalse(await self.world.add_relationship(source, PARENT, target))
        roots = EntityFilter(entities=(a, b, c, d))
        match = RelationshipMatch((RelationshipStep(PARENT), RelationshipStep(PARENT)), EntityFilter(entities=(d,)))
        result = await self.world.query(filter=roots, related=(match,))
        self.assertEqual([r.entity for r in result.rows], [a])
        incoming = RelationshipMatch((RelationshipStep(PARENT, incoming=True),), EntityFilter(entities=(a,)))
        self.assertEqual([r.entity for r in (await self.world.query(filter=roots, related=(incoming,))).rows], [b, c])
        independent = tuple(RelationshipMatch((RelationshipStep(PARENT),), EntityFilter(entities=(e,))) for e in (b, c))
        self.assertEqual([r.entity for r in (await self.world.query(filter=roots, related=independent)).rows], [a])
        edges = await self.world.relationships()
        self.assertEqual(len([edge for edge in edges if edge.source in (a, b, c, d)]), 5)
        self.assertTrue(await self.world.remove_relationship(d, PARENT, a))
        self.assertFalse(await self.world.remove_relationship(d, PARENT, a))
        # Delete a separate endpoint so entity cleanup remains valid.
        extra = await self.world.create_entity()
        await self.world.add_relationship(a, PARENT, extra)
        await self.world.delete_entity(extra)
        self.assertFalse(any(edge.target == extra for edge in await self.world.relationships()))

    async def test_instance_declarations_are_idempotent_and_independent_of_execution(self):
        a, b = await self.entities(2)
        await self.world.attach_behaviour(a, DEVICE)
        await self.world.attach_behaviour(a, DEVICE)
        await self.world.attach_behaviour(b, DEVICE)
        await self.world.declare_service(WORKER)
        await self.world.declare_service(WORKER)
        await self.world.declare_system(SYSTEM)
        snapshot = await self.world.instances(a)
        self.assertEqual([(i.address.entity, i.address.type_id, i.availability) for i in snapshot.behaviours],
                         [(a, DEVICE, Availability.UNAVAILABLE)])
        self.assertEqual([(i.type_id, i.availability) for i in snapshot.services if i.type_id == WORKER],
                         [(WORKER, Availability.UNAVAILABLE)])
        self.assertEqual([(i.type_id, i.availability) for i in snapshot.systems], [(SYSTEM, Availability.UNAVAILABLE)])
        self.assertTrue(await self.world.detach_behaviour(a, DEVICE))
        self.assertFalse(await self.world.detach_behaviour(a, DEVICE))
        self.assertTrue(await self.world.remove_service(WORKER))
        self.assertFalse(await self.world.remove_service(WORKER))
        self.assertTrue(await self.world.remove_system(SYSTEM))
        self.assertFalse(await self.world.remove_system(SYSTEM))

    async def test_foreign_contexts_invalid_kinds_and_stale_query_contracts(self):
        (entity,) = await self.entities(1)
        other = await self.client.world(2)
        with self.assertRaises(ValueError):
            await other.query(filter=EntityFilter(entities=(entity,)))
        with self.assertRaises(ValueError):
            await other.add_relationship(other.entity(1), PARENT, entity)
        with self.assertRaises(ValueError):
            await self.world.query(related=(RelationshipMatch((RelationshipStep(PARENT),),
                                                             EntityFilter(entities=(other.entity(1),))),))
        with self.assertRaises(ValueError):
            await self.world.query(filter=EntityFilter(entities=()), project=(DEVICE,))
        with self.assertRaises(ValueError):
            await self.world.query(filter=EntityFilter(all=(Presence.behaviour(COUNTER),)))
        with self.assertRaises(ValueError):
            await self.world.query(project=(stale.test_sdk_v1_0_0.counter.Value,))
        with self.assertRaises(ValueError):
            RelationshipMatch(())
        with self.assertRaises(ValueError):
            await self.world.query(related=(RelationshipMatch((RelationshipStep(PARENT, incoming=1),)),))
        old_query = await self.world.query(filter=EntityFilter(entities=(entity,)))
        async with await Client.connect(URL, TOKEN) as new:
            world = await new.world(1)
            with self.assertRaises(ValueError):
                await world.query(filter=EntityFilter(entities=(old_query.rows[0].entity,)))

    async def test_capability_enforcement_for_reads_writes_and_lifecycle(self):
        (entity,) = await self.entities(1)
        async with await Client.connect(URL, READ_TOKEN) as client:
            world = await client.world(1)
            local = world.entity(entity.id)
            operations = [lambda: world.attach_behaviour(local, DEVICE),
                          lambda: world.declare_service(WORKER), lambda: world.declare_system(SYSTEM),
                          lambda: world.add_relationship(local, PARENT, local),
                          lambda: world.lifecycle(LifecycleAction.START),
                          lambda: world.install_schemas(["package denied:schema@1.0.0;"])]
            for operation in operations:
                with self.assertRaises(RemoteError) as error:
                    await operation()
                self.assertEqual(error.exception.code, "forbidden")
            await world.query(filter=EntityFilter(entities=(local,)))
            await world.relationships()
            await world.instances(local)
            await world.lifecycle()
        async with await Client.connect(URL, TOKEN, [Capability.WRITE]) as client:
            world = client.world_with_schemas(1, generated.SCHEMAS)
            with self.assertRaises(RemoteError):
                await world.query(filter=EntityFilter(entities=(world.entity(entity.id),)))
        async with await Client.connect(URL, TOKEN, [Capability.LIFECYCLE]) as client:
            world = client.world_with_schemas(1, generated.SCHEMAS)
            running = await world.lifecycle(LifecycleAction.START)
            self.assertEqual(running.state, WorldState.RUNNING)
            with self.assertRaises(RemoteError):
                await world.lifecycle()
            with self.assertRaises(RemoteError):
                await world.report_lifecycle(running, PluginState.READY)
            await world.lifecycle(LifecycleAction.STOP)

    async def test_query_limit_is_an_error_and_never_a_truncated_success(self):
        entities = await self.entities(129)
        with self.assertRaises(RemoteError) as error:
            await self.world.query(filter=EntityFilter(entities=tuple(entities)))
        self.assertEqual(error.exception.code, "result_limit")
        result = await self.world.query(filter=EntityFilter(entities=tuple(entities[:128])))
        self.assertEqual(len(result.rows), 128)

    async def test_schema_installation_refresh_and_atomic_failure(self):
        source = "// private-schema-comment\npackage test:python-installed@1.0.0; component payload { value: u64 }"
        async with await Client.connect(URL, TOKEN, [Capability.INSTALL_SCHEMA]) as installer:
            local = installer.world_with_schemas(1, generated.SCHEMAS)
            await local.install_schemas([source])
            self.assertNotIn("test:python-installed@1.0.0", local.schemas.packages)
            with self.assertRaises(RemoteError):
                await local.refresh_schemas()
        (entity,) = await self.entities(1)
        old_schema = self.world.schemas
        await self.world.refresh_schemas()
        self.assertIsNot(self.world.schemas, old_schema)
        await self.world.set_component(entity, "test:python-installed@1.0.0/payload", {"value": 7})
        self.assertEqual((await self.world.get_component(entity, "test:python-installed@1.0.0/payload")).value, {"value": 7})
        async with await Client.connect(URL, TOKEN, [Capability.INSTALL_SCHEMA]) as installer:
            local = installer.world_with_schemas(1, generated.SCHEMAS)
            with self.assertRaises(RemoteError) as error:
                await local.install_schemas([source.replace("u64", "u32")])
            self.assertEqual(error.exception.code, "schema_conflict")
            with self.assertRaises(RemoteError) as error:
                await local.install_schemas(["package rejected:partial@1.0.0; component a;",
                                             "package rejected:invalid@1.0.0; component a { x: missing }"])
            self.assertEqual(error.exception.code, "schema_error")
            with self.assertRaises(ValueError):
                await local.install_schemas([])
        await self.world.refresh_schemas()
        self.assertNotIn("rejected:partial@1.0.0", self.world.schemas.packages)

    async def test_schema_sources_round_trip_exact_fingerprints_and_require_read(self):
        import json
        import os
        from pathlib import Path
        import tempfile
        rows = await self.world._request(33, [])
        expected = sorted((name, self.world.schemas.fingerprint(name)) for name in self.world.schemas.packages)
        self.assertEqual(sorted((name, fingerprint) for name, fingerprint, _ in rows), expected)
        with tempfile.TemporaryDirectory(prefix="framework-python-source-") as directory:
            inputs = []
            for index, (_, _, source) in enumerate(rows):
                self.assertIsInstance(source, bytes)
                self.assertNotIn(b"private-schema-comment", source)
                path = Path(directory) / f"schema-{index}.framework"
                path.write_bytes(source)
                inputs.append(str(path))
            compiler = await asyncio.create_subprocess_exec(os.environ["FRAMEWORK_SCHEMA_BIN"], "link", *inputs,
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
            output, error = await asyncio.wait_for(compiler.communicate(), 15)
            self.assertEqual(compiler.returncode, 0, error.decode())
            bundle = json.loads(output)
            self.assertEqual(sorted((p["schema"]["package"], p["fingerprint"]) for p in bundle["packages"]), expected)
        async with await Client.connect(URL, TOKEN, [Capability.WRITE]) as writer:
            local = writer.world_with_schemas(1, generated.SCHEMAS)
            with self.assertRaises(RemoteError) as error:
                await local._request(33, [])
            self.assertEqual(error.exception.code, "forbidden")

    async def test_lifecycle_reports_notifications_generations_and_connection_scopes(self):
        async with await Client.connect(URL, TOKEN, [Capability.READ, Capability.WRITE, Capability.LIFECYCLE]) as controller:
            world = await controller.world(1)
            await world.declare_service(WORKER)
            await world.lifecycle(LifecycleAction.STOP)
            async with await Client.connect(URL, TOKEN, [Capability.EXECUTE]) as plugin:
                local = plugin.world_with_schemas(1, generated.SCHEMAS)
                # Wire fixture supplies ownership; public implementation dispatch is a later slice.
                await plugin._request(1, 34, [WORKER, local.schemas.fingerprint(WORKER)])
                snapshot = await world.instances()
                self.assertEqual(next(i.availability for i in snapshot.services if i.type_id == WORKER), Availability.AVAILABLE)
                with self.assertRaises(RemoteError) as error:
                    await world.remove_service(WORKER)
                self.assertEqual(error.exception.code, "in_use")
                initial = await world.lifecycle()
                running = await world.lifecycle(LifecycleAction.START)
                self.assertEqual(running.state, WorldState.RUNNING)
                self.assertGreater(running.generation, initial.generation)
                self.assertEqual(await world.lifecycle(LifecycleAction.START), running)
                notification = await asyncio.wait_for(plugin.next_notification(), 2)
                token = notification.lifecycle_status
                self.assertEqual((token.state, token.generation), (running.state, running.generation))
                await local.report_lifecycle(token, PluginState.FAILED, "device offline")
                self.assertIn((PluginState.FAILED, "device offline"), [(r.status, r.message) for r in (await world.instances()).reports])
                await local.report_lifecycle(token, PluginState.READY)
                paused = await world.lifecycle(LifecycleAction.PAUSE)
                self.assertEqual(paused.state, WorldState.PAUSED)
                with self.assertRaises(RemoteError) as error:
                    await local.report_lifecycle(token, PluginState.READY)
                self.assertEqual(error.exception.code, "stale_lifecycle")
                with self.assertRaises(ValueError):
                    await local.report_lifecycle(running, PluginState.READY)
                paused_token = (await asyncio.wait_for(plugin.next_notification(), 2)).lifecycle_status
                await local.report_lifecycle(paused_token, PluginState.READY)
                other = plugin.world_with_schemas(2, generated.SCHEMAS)
                with self.assertRaises(ValueError):
                    await other.report_lifecycle(paused_token, PluginState.READY)
                with self.assertRaises(ValueError):
                    await local.report_lifecycle(paused_token, PluginState.FAILED, "x" * 4097)
                await world.lifecycle(LifecycleAction.STOP)
                await plugin._request(1, 15, [WORKER])
                self.assertTrue(await world.remove_service(WORKER))
            async with await Client.connect(URL, TOKEN, [Capability.EXECUTE]) as replacement:
                replacement_world = replacement.world_with_schemas(1, generated.SCHEMAS)
                with self.assertRaises(ValueError):
                    await replacement_world.report_lifecycle(paused_token, PluginState.READY)


if __name__ == "__main__":
    unittest.main()
