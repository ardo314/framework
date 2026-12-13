import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";

export async function runRelationships({ page, world, other, connect, waitText }) {
  const firstType = "test:inspector-relations@1.0.0/parent", secondType = "test:inspector-relations@2.0.0/parent";
  const sources = [1, 2].map(v => `package test:inspector-relations@${v}.0.0; relationship parent;`);
  await world.installSchemas(sources); await world.refreshSchemas(); await other.installSchemas(sources); await other.refreshSchemas();
  const a = world.entity(1n), b = await world.createEntity(), c = await world.createEntity();
  const oa = other.entity(1n), ob = await other.createEntity();
  await page.setViewportSize({ width: 1280, height: 1000 });
  await page.locator("#refresh").click(); await waitText("#message", "Schema snapshot refreshed"); await page.locator('[data-view="relationships"]').click();
  const browse = async (type, anchor, direction = "outgoing") => {
    await page.locator("#relationship-type").selectOption(type); await page.locator("#relationship-anchor").fill(String(anchor));
    await page.locator("#relationship-direction").selectOption(direction); await page.locator("#relationship-browse").click(); await waitText("#relationship-status", "Watching direct neighbours");
  };
  const row = (source, target) => page.locator(`#relationship-list [data-source="${source}"][data-target="${target}"]`);
  const waitRow = (source, target, present = true) => page.waitForFunction(({ source, target, present }) => !!document.querySelector(`#relationship-list [data-source="${source}"][data-target="${target}"]`) === present, { source: String(source), target: String(target), present });
  const add = async (neighbour, expected = "Relationship added.") => { await page.locator("#relationship-neighbour").fill(String(neighbour)); await page.locator("#relationship-add").click(); await waitText("#relationship-status", expected); };
  const remove = async (source, target, accept) => {
    const dialog = page.waitForEvent("dialog"), click = row(source, target).getByRole("button", { name: "Remove relationship" }).click(); const prompt = await dialog;
    assert.ok(prompt.message().includes(`entity ${source} → entity ${target} in world 1`));
    if (accept) await prompt.accept(); else await prompt.dismiss(); await click;
  };
  await browse(firstType, a.id); await add(b.id); await waitRow(a.id, b.id);
  assert.equal((await world.relationships()).filter(r => r.typeId === firstType).length, 1);
  await add(b.id, "Relationship already present."); assert.equal((await world.relationships()).filter(r => r.typeId === firstType).length, 1);
  await remove(a.id, b.id, false); await waitRow(a.id, b.id);
  await page.evaluate(() => holdInspectorRequests()); await remove(a.id, b.id, true);
  await page.waitForFunction(() => pendingInspectorRequests() > 0); await world.removeRelationship(a, firstType, b);
  await page.evaluate(() => releaseInspectorRequests()); await waitText("#relationship-status", "Relationship already absent."); await waitRow(a.id, b.id, false);
  assert.ok((await world.query()).rows.some(r => r.entity.id === b.id));
  // Live structural queries observe peer additions/removals in both directions.
  await world.addRelationship(a, firstType, b); await waitRow(a.id, b.id);
  await world.addRelationship(c, firstType, b);
  await browse(firstType, b.id, "incoming"); await waitRow(a.id, b.id); await waitRow(c.id, b.id);
  await add(b.id); await waitRow(b.id, b.id); // Self-edge.
  await world.addRelationship(b, firstType, a); // Cycle with a -> b is permitted.
  await browse(firstType, b.id); await waitRow(b.id, b.id); await waitRow(b.id, a.id);
  await world.removeRelationship(b, firstType, a); await waitRow(b.id, a.id, false);
  // Exact versions remain separate even with identical declaration names.
  await browse(secondType, a.id); await waitText("#relationship-count", "0 direct"); await add(c.id); await waitRow(a.id, c.id);
  assert.equal((await world.relationships()).filter(r => r.typeId === firstType).length, 3);
  await browse(firstType, a.id); await waitRow(a.id, b.id); await waitRow(a.id, c.id, false);
  await add("18446744073709551615", "Framework error"); assert.equal(await page.locator("#relationship-neighbour").inputValue(), "18446744073709551615");
  await page.locator("#relationship-neighbour").fill("18446744073709551616"); assert.equal(await page.locator("#relationship-add").isEnabled(), false);
  await page.locator("#relationship-neighbour").fill("0"); assert.equal(await page.locator("#relationship-add").isEnabled(), false);
  // Deletion automatically removes the live neighbour row, preserving the anchor.
  await world.deleteEntity(b); await waitRow(a.id, b.id, false); assert.equal(await page.locator("#relationship-anchor").inputValue(), a.id.toString());
  // A mutation held during a world switch keeps its original world and cannot repaint the new view.
  await page.locator("#relationship-neighbour").fill(c.id.toString()); await page.evaluate(() => holdInspectorRequests()); await page.locator("#relationship-add").click();
  await page.waitForFunction(() => pendingInspectorRequests() > 0); await page.locator("#world").selectOption("2"); await page.evaluate(() => releaseInspectorRequests());
  await browse(firstType, oa.id); await waitText("#relationship-count", "0 direct");
  assert.ok((await world.relationships()).some(r => r.source.id === a.id && r.target.id === c.id && r.typeId === firstType));
  assert.equal((await other.relationships()).some(r => r.typeId === firstType), false);
  await add(ob.id); await waitRow(oa.id, ob.id);
  // Switch while opening a query: drain the stale handshake without closing the session.
  await page.evaluate(() => holdInspectorRequests()); await page.locator("#relationship-browse").click(); await page.waitForFunction(() => pendingInspectorRequests() > 0);
  await page.locator("#world").selectOption("1"); await page.evaluate(() => releaseInspectorRequests()); await browse(firstType, a.id); await waitRow(a.id, c.id);
  // A held removal reply cannot remove rows from the next world's view.
  await page.evaluate(() => holdInspectorRequests()); await remove(a.id, c.id, true); await page.waitForFunction(() => pendingInspectorRequests() > 0);
  await page.locator("#world").selectOption("2"); await page.evaluate(() => releaseInspectorRequests()); await browse(firstType, oa.id); await waitRow(oa.id, ob.id);
  assert.equal((await world.relationships()).some(r => r.typeId === firstType), false);
  await page.screenshot({ path: fileURLToPath(new URL("../artifacts/relationships.png", import.meta.url)), fullPage: true });
  await page.setViewportSize({ width: 360, height: 800 }); assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  await page.locator("#disconnect").click(); await connect("inspector-browser-read-credential-0000001", true); await page.locator('[data-view="relationships"]').click();
  await browse(secondType, a.id); await waitRow(a.id, c.id);
  assert.equal(await page.locator("#relationship-add").isEnabled(), false); assert.equal(await row(a.id, c.id).getByRole("button").isEnabled(), false);
  await world.removeRelationship(a, secondType, c); await waitRow(a.id, c.id, false);
  console.log("Relationships: reflected types, live directions, idempotence, self/cyclic edges, exact versions, validation, read-only and stale mutation/query fencing passed.");
}
