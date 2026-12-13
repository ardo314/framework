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
  assert.equal(await page.locator("#relationship-anchor").inputValue(), a.id.toString(), "Untouched editors still receive an initial entity suggestion");
  await page.evaluate(() => {
    globalThis.relationshipHistory = [];
    const observer = new MutationObserver(() => {
      relationshipHistory.push({ world: document.querySelector("#world").value, type: document.querySelector("#relationship-type").value, anchor: document.querySelector("#relationship-anchor").value, direction: document.querySelector("#relationship-direction").value, query: { ...document.querySelector("#relationship-list").dataset }, status: document.querySelector("#relationship-status").textContent });
      if (relationshipHistory.length > 64) relationshipHistory.shift();
    });
    observer.observe(document.querySelector("#relationship-list"), { attributes: true, childList: true }); observer.observe(document.querySelector("#relationship-status"), { childList: true });
    globalThis.stopRelationshipHistory = () => observer.disconnect();
  });
  const browse = async (type, anchor, direction = "outgoing") => {
    const expected = { world: await page.locator("#world").inputValue(), type, anchor: String(anchor), direction };
    try {
      await page.locator("#relationship-type").selectOption(type); await page.locator("#relationship-anchor").fill(String(anchor));
      await page.locator("#relationship-direction").selectOption(direction); await page.locator("#relationship-browse").click();
      await page.waitForFunction(expected => { const query = document.querySelector("#relationship-list").dataset; return query.state === "live" && Object.entries(expected).every(([key, value]) => query[key] === value); }, expected);
    } catch (error) { await diagnostics({ query: expected }); throw error; }
  };
  const row = (source, target) => page.locator(`#relationship-list [data-source="${source}"][data-target="${target}"]`);
  const waitRow = async (source, target, present = true) => {
    try { await page.waitForFunction(({ source, target, present }) => !!document.querySelector(`#relationship-list [data-source="${source}"][data-target="${target}"]`) === present, { source: String(source), target: String(target), present }); }
    catch (error) { await diagnostics({ source: String(source), target: String(target), present }); throw error; }
  };
  async function diagnostics(expected) {
      const ui = await page.evaluate(() => ({ selectedWorld: document.querySelector("#world").value, type: document.querySelector("#relationship-type").value, anchor: document.querySelector("#relationship-anchor").value, direction: document.querySelector("#relationship-direction").value,
        query: { ...document.querySelector("#relationship-list").dataset }, rows: [...document.querySelectorAll("#relationship-list [data-source]")].map(e => ({ ...e.dataset })), relationshipStatus: document.querySelector("#relationship-status").textContent, connectionStatus: document.querySelector("#status").textContent, message: document.querySelector("#message").textContent, history: relationshipHistory }));
      const server = await Promise.all([world, other].map(async w => {
        try { const tuples = (await w.relationships()).map(r => ({ source: String(r.source.id), type: r.typeId, target: String(r.target.id) }));
          const query = ui.query.type && ui.query.anchor ? (await w.query({ related: [{ path: [{ typeId: ui.query.type, incoming: ui.query.direction === "outgoing" }], target: { entities: [w.entity(BigInt(ui.query.anchor))] } }] })).rows.map(r => String(r.entity.id)) : null;
          return { world: String(w.scope.world), tuples, query };
        } catch (failure) { return { world: String(w.scope.world), error: String(failure) }; }
      }));
      console.error("Relationship assertion context:", JSON.stringify({ expected, ui, server }));
  }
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
  await page.evaluate(async () => {
    const { World } = await import("/sdk/index.js"), original = World.prototype.subscribeQuery;
    let release, held = false; const gate = new Promise(resolve => { release = resolve; });
    globalThis.entitySnapshotHeld = () => held;
    globalThis.releaseEntitySnapshot = release;
    globalThis.restoreEntitySnapshot = () => { release(); World.prototype.subscribeQuery = original; };
    World.prototype.subscribeQuery = async function(query = {}, options) {
      const feed = await original.call(this, query, options);
      if (this.scope.world === 1n && !query.related && !query.project && !query.filter) { held = true; await gate; }
      return feed;
    };
  });
  await page.evaluate(() => holdInspectorRequests()); await page.locator("#relationship-browse").click(); await page.waitForFunction(() => pendingInspectorRequests() > 0);
  await page.locator("#world").selectOption("1"); await page.evaluate(() => releaseInspectorRequests()); await page.waitForFunction(() => entitySnapshotHeld());
  await page.locator('[data-view="runtime"]').click(); await page.locator("#runtime-entity").focus();
  await page.locator('[data-view="invocation"]').click(); await page.locator("#invoke-target").selectOption("test:inspector@1.0.0/worker"); await page.locator("#invoke-entity").focus();
  await page.locator('[data-view="relationships"]').click();
  await page.locator("#relationship-type").selectOption(firstType);
  await page.locator("#relationship-anchor").focus(); await page.keyboard.press("ControlOrMeta+A");
  const beforeSnapshot = await page.locator("#relationship-anchor").inputValue(); assert.equal(beforeSnapshot, "");
  await page.evaluate(() => releaseEntitySnapshot()); await page.waitForFunction(() => document.querySelector("#relationship-entities").options.length > 0);
  const afterSnapshot = await page.locator("#relationship-anchor").inputValue(); await page.keyboard.insertText(String(a.id));
  const afterTyping = await page.locator("#relationship-anchor").inputValue();
  console.log("Controlled anchor edit:", JSON.stringify({ beforeSnapshot, afterSnapshot, afterTyping, expected: String(a.id) }));
  assert.equal(afterTyping, String(a.id), "Late entity discovery changed the focused editor before typing completed");
  assert.equal(afterSnapshot, "", "Entity discovery preserves an empty focused editor");
  for (const editor of ["#runtime-entity", "#invoke-entity"]) assert.equal(await page.locator(editor).inputValue(), "", "Ownership survives blur into another inspector view");
  await page.locator("#relationship-browse").click(); await waitText("#relationship-status", "Watching direct neighbours"); await waitRow(a.id, c.id); await page.evaluate(() => restoreEntitySnapshot());
  // User-cleared drafts remain empty after blur and later entity updates.
  await page.locator("#relationship-anchor").fill(""); await page.locator("#relationship-neighbour").focus();
  const discovered = await world.createEntity(); await page.waitForFunction(id => [...document.querySelector("#relationship-entities").options].some(o => o.value === id), String(discovered.id));
  for (const editor of ["#relationship-anchor", "#runtime-entity", "#invoke-entity"]) assert.equal(await page.locator(editor).inputValue(), "");
  await world.deleteEntity(discovered); await browse(firstType, a.id); await waitRow(a.id, c.id);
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
  await page.evaluate(() => stopRelationshipHistory());
  console.log("Relationships: reflected types, live directions, idempotence, self/cyclic edges, exact versions, validation, read-only and stale mutation/query fencing passed.");
}
