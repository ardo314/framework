import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { register } from "@framework/world-sdk/node";

export async function runEntityActions({ page, world, other, connect, waitText }) {
  await page.setViewportSize({ width: 1280, height: 1000 });
  await page.locator('[data-view="entities"]').click();
  const counter = "test:inspector@1.0.0/counter", worker = "test:inspector@1.0.0/worker";
  const editor = page.locator("#editor");
  const select = async id => { await page.getByRole("button", { name: `Entity ${id}`, exact: true }).click(); await page.locator("#component").selectOption(counter); await page.waitForFunction(() => !document.querySelector("#reload").disabled); };
  const confirm = async (id, accept, expected) => {
    const dialog = page.waitForEvent("dialog"); const click = page.locator(id).click(); const prompt = await dialog;
    assert.ok(prompt.message().includes(expected), prompt.message()); if (accept) await prompt.accept(); else await prompt.dismiss(); await click;
  };
  const ids = async w => (await w.query()).rows.map(r => r.entity.id);
  const before = await ids(world), otherBefore = await ids(other);
  await page.locator("#filter").fill("does-not-match"); await page.locator("#entity-create").click(); await waitText("#message", "Created entity");
  const created = (await ids(world)).filter(id => !before.includes(id)); assert.equal(created.length, 1); const id = created[0];
  assert.equal(await page.locator("#entity-title").textContent(), `Entity ${id}`); assert.equal(await page.locator("#filter").inputValue(), "");
  assert.deepEqual(await ids(other), otherBefore);
  await page.locator("#component").selectOption(counter); await waitText("#presence", "Component absent");
  assert.equal(await page.locator("#component-remove").isEnabled(), false);
  await editor.fill('{"value":"11","label":"created"}'); await page.locator("#save").click(); await waitText("#message", "Component saved."); await page.waitForFunction(() => !document.querySelector("#component-remove").disabled);
  await editor.fill('{"value":"12","label":"draft"}');
  await confirm("#component-remove", false, `entity ${id} in world 1`); assert.match(await editor.inputValue(), /draft/);
  assert.equal((await world.getComponent(world.entity(id), counter)).value.value, 11n);
  await world.setComponent(world.entity(id), counter, { value: 13n, label: "peer" }); await waitText("#edit-status", "Remote value changed");
  await confirm("#component-remove", true, "last-read revision"); await waitText("#message", "revision_conflict"); assert.match(await editor.inputValue(), /draft/);
  assert.equal((await world.getComponent(world.entity(id), counter)).value.value, 13n);
  await page.locator("#reload").click(); await page.waitForFunction(() => document.querySelector("#editor").value.includes('"13"'));
  await confirm("#component-remove", true, counter); await waitText("#message", "Component removed."); await waitText("#presence", "Component absent");
  assert.equal((await world.getComponent(world.entity(id), counter)).value, null); assert.ok((await ids(world)).includes(id));
  await confirm("#entity-delete", false, `Delete entity ${id} in world 1`); assert.ok((await ids(world)).includes(id));
  // Runtime registration ownership rejects deletion without changing data/edges/drafts.
  await world.attachBehaviour(world.entity(id), worker); await world.setComponent(world.entity(id), counter, { value: 99n, label: "protected" });
  await world.installSchemas(["package test:inspector-actions@1.0.0; component link { owner: entity-ref } relationship parent;"]); await world.refreshSchemas();
  const survivor = await world.createEntity(), link = "test:inspector-actions@1.0.0/link", parent = "test:inspector-actions@1.0.0/parent";
  await world.setComponent(survivor, link, { owner: world.entity(id) }); await world.addRelationship(survivor, parent, world.entity(id));
  await select(id); await editor.fill('{"value":"100","label":"keep draft"}');
  const owner = await register(world, worker, () => undefined);
  try {
    await confirm("#entity-delete", true, `Delete entity ${id}`); await waitText("#message", "in_use");
    assert.match(await editor.inputValue(), /keep draft/); assert.equal((await world.getComponent(world.entity(id), counter)).value.value, 99n);
    assert.equal((await world.relationships()).length, 1);
  } finally { await owner.unregister(); }
  await confirm("#entity-delete", true, "stored references remain unchanged"); await waitText("#message", `Deleted entity ${id}`);
  assert.equal((await ids(world)).includes(id), false); assert.ok((await ids(world)).includes(survivor.id));
  assert.equal((await world.relationships()).length, 0); assert.equal((await world.getComponent(survivor, link)).value.owner.id, id);
  assert.equal(await page.locator("#entity-title").textContent(), "Select an entity"); assert.equal(await editor.inputValue(), "");
  // An admitted create cannot steal a newer selection or cross into another world.
  const beforeDelayed = await ids(world); await page.evaluate(() => holdInspectorRequests()); await page.locator("#entity-create").click();
  await page.waitForFunction(() => pendingInspectorRequests() > 0); await selectDuringHold(1n); await page.evaluate(() => releaseInspectorRequests());
  await waitText("#message", "Created entity"); assert.equal(await page.locator("#entity-title").textContent(), "Entity 1");
  const delayedId = (await ids(world)).find(id => !beforeDelayed.includes(id)); assert.ok(delayedId);
  // Remove from world 1 while switching to world 2: only the captured target changes.
  await select(1n); const otherValue = (await other.getComponent(other.entity(1n), counter)).value;
  await page.evaluate(() => holdInspectorRequests()); await confirm("#component-remove", true, "world 1");
  await page.waitForFunction(() => pendingInspectorRequests() > 0); await page.locator("#world").selectOption("2"); await page.evaluate(() => releaseInspectorRequests());
  await select(1n); assert.equal((await world.getComponent(world.entity(1n), counter)).value, null);
  assert.deepEqual((await other.getComponent(other.entity(1n), counter)).value, otherValue); assert.match(await editor.inputValue(), /world two/);
  // A deletion reply from the previous world cannot clear the new selection.
  await page.locator("#world").selectOption("1"); await select(delayedId);
  await page.evaluate(() => holdInspectorRequests()); await confirm("#entity-delete", true, `Delete entity ${delayedId} in world 1`);
  await page.waitForFunction(() => pendingInspectorRequests() > 0); await page.locator("#world").selectOption("2");
  await page.evaluate(() => releaseInspectorRequests()); await select(1n);
  assert.equal((await ids(world)).includes(delayedId), false); assert.ok((await ids(other)).includes(1n));
  assert.equal(await page.locator("#entity-title").textContent(), "Entity 1");
  // A peer deletion clears the current selection through the live query.
  const temporary = await other.createEntity(); await select(temporary.id); await other.deleteEntity(temporary);
  await waitText("#entity-title", "Select an entity"); assert.equal(await page.locator("#entity-delete").isEnabled(), false);
  // A held request abandoned by disconnect is never replayed on reconnect.
  const beforeDisconnect = await ids(other); await page.evaluate(() => holdInspectorRequests()); await page.locator("#entity-create").click();
  await page.waitForFunction(() => pendingInspectorRequests() > 0); await page.locator("#disconnect").click(); await page.evaluate(() => releaseInspectorRequests());
  await connect("inspector-browser-write-credential-000001"); assert.deepEqual(await ids(other), beforeDisconnect);
  await select(survivor.id); await page.screenshot({ path: fileURLToPath(new URL("../artifacts/entity-actions.png", import.meta.url)), fullPage: true });
  await page.setViewportSize({ width: 360, height: 800 }); assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  console.log("Entity actions: create/select, confirmation, revision removal, registered deletion rejection, reference/edge rules, read-only and stale-reply fencing passed.");

  async function selectDuringHold(id) { await page.getByRole("button", { name: `Entity ${id}`, exact: true }).click(); }
}
