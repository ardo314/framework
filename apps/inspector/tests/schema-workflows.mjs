import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";

export async function runSchemaWorkflows({ page, world, other, url, connect, waitText }) {
  await page.setViewportSize({ width: 1280, height: 1000 });
  const schemaToken = "inspector-browser-schema-credential-00001";
  const chooseSchemas = () => page.locator('[data-view="schemas"]').click();
  const sourceContains = async text => { try { await page.waitForFunction(text => document.querySelector("#source-text").value.replace(/\s+/g, "").includes(text), text); } catch (error) { console.error("Schema UI:", await page.locator("#schema-status").textContent(), "Source:", await page.locator("#source-text").inputValue()); throw error; } };
  const selectSource = async id => { await page.waitForFunction(id => [...document.querySelector("#source-package").options].some(o => o.value === id), id); await page.locator("#source-package").selectOption(id); await sourceContains(id); };
  const draft = () => page.locator(".schema-draft");
  const install = async expected => {
    await page.locator("#schema-install").click();
    await page.waitForFunction(() => { const text = document.querySelector("#schema-status").textContent; return text && !text.startsWith("Installing"); });
    const status = await page.locator("#schema-status").textContent(); assert.ok(status.includes(expected), status);
  };
  const canonical = (await world.schemaSources()).find(s => s.packageId === "test:inspector@1.0.0");
  await chooseSchemas(); await selectSource("test:inspector@1.0.0");
  assert.equal(await page.locator("#source-text").inputValue(), canonical.source);
  assert.equal(await page.locator("#source-fingerprint").textContent(), canonical.fingerprint);
  assert.equal(await page.locator("#schema-install").isEnabled(), false); assert.equal(await draft().isEnabled(), false);
  // Clipboard denial remains usable through manual selection and copy.
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async () => { throw new Error("denied"); } } }));
  await page.locator("#source-copy").click(); await waitText("#schema-status", "manual copy");
  assert.equal(await page.locator("#source-text").evaluate(e => e.selectionEnd - e.selectionStart), canonical.source.length);
  await page.locator("#disconnect").click();
  // A credential alone does not opt this session into installation.
  await connect(schemaToken); await chooseSchemas(); await selectSource("test:inspector@1.0.0");
  assert.equal(await page.locator("#source-draft").isEnabled(), false);
  const denial = await page.evaluate(async ({ url, token }) => {
    const sdk = await import("/sdk/index.js"), client = await sdk.Client.connect(url, token, { capabilities: [0, 1] });
    try { await (await client.world(1n)).installSchemas(["package denied:test@1.0.0; component value { n: u64 }"]); return "unexpected success"; }
    catch (error) { return error.code; } finally { client.close(); }
  }, { url, token: schemaToken });
  assert.equal(denial, "forbidden");
  await page.locator("#disconnect").click(); await connect(schemaToken, false, true); await chooseSchemas();
  await selectSource("test:inspector@1.0.0"); await waitText("#schema-permission", "InstallSchema granted");
  assert.equal(await page.locator("#allow-install").isEnabled(), false);
  await page.locator("#source-draft").click(); assert.equal(await draft().inputValue(), canonical.source);
  const conflict = canonical.source.replace(/value\s*:\s*u64/, "value: u32"); assert.notEqual(conflict, canonical.source);
  await draft().fill(conflict); await install("schema_conflict"); assert.equal(await draft().inputValue(), conflict);
  const versioned = conflict.replace(/@\s*1\s*\.\s*0\s*\.\s*0/g, "@ 2.0.0");
  await draft().fill(versioned); await install("Installed 1 package source(s)");
  assert.equal((await world.schemaSources()).some(s => s.packageId === "test:inspector@2.0.0"), true);
  assert.equal((await world.getComponent(world.entity(1n), "test:inspector@1.0.0/counter")).value.value, 55n);
  const invalid = "package test:inspector-invalid@1.0.0; component broken {";
  await draft().fill(invalid); await install("schema_error"); assert.equal(await draft().inputValue(), invalid);
  const missing = "package test:inspector-missing@1.0.0; component missing { use test:absent/types@1.0.0.{count}; value: count }";
  await draft().fill(missing); await install("schema_error"); assert.equal(await draft().inputValue(), missing);
  // A failing package prevents its otherwise-valid companion from becoming visible.
  const atomic = "package test:inspector-atomic@1.0.0; component marker {}";
  await draft().fill(atomic); await page.locator("#schema-add").click(); await draft().nth(1).fill(conflict);
  await install("schema_conflict"); assert.equal(await draft().nth(0).inputValue(), atomic); assert.equal(await draft().nth(1).inputValue(), conflict);
  assert.equal((await world.schemaSources()).some(s => s.packageId === "test:inspector-atomic@1.0.0"), false);
  const types = "package test:inspector-ui-types@1.0.0; interface values { type count = u64; }";
  const application = "package test:inspector-ui@1.0.0; component counter { use test:inspector-ui-types/values@1.0.0.{count}; value: count }";
  await draft().nth(0).fill(application); await draft().nth(1).fill(types); await install("Installed 2 package source(s)");
  assert.equal(await draft().nth(0).inputValue(), application);
  await page.locator("#source-package").selectOption("test:inspector-ui@1.0.0"); await sourceContains("test:inspector-ui@1.0.0");
  await page.screenshot({ path: fileURLToPath(new URL("../artifacts/schemas.png", import.meta.url)), fullPage: true });
  await world.refreshSchemas(); assert.equal((await other.schemaSources()).some(s => s.packageId === "test:inspector-ui@1.0.0"), false);
  await page.locator('[data-view="entities"]').click(); await page.getByRole("button", { name: "Entity 1", exact: true }).click();
  await page.locator("#component").selectOption("test:inspector-ui@1.0.0/counter"); await waitText("#presence", "Component absent");
  await page.locator("#editor").fill('{"value":"18446744073709551615"}'); await page.locator("#save").click(); await waitText("#message", "Component saved.");
  assert.equal((await world.getComponent(world.entity(1n), "test:inspector-ui@1.0.0/counter")).value.value.value, 18446744073709551615n);
  // Sending an install and then changing world must not target or repaint that world.
  await chooseSchemas(); await page.locator("#schema-drafts button").last().click();
  const delayed = "package test:inspector-delayed@1.0.0; component marker {}";
  await draft().fill(delayed); await page.evaluate(() => holdInspectorRequests()); await page.locator("#schema-install").click();
  await page.waitForFunction(() => pendingInspectorRequests() > 0);
  await page.locator("#world").selectOption("2"); await page.evaluate(() => releaseInspectorRequests());
  await waitText("#message", "Connected. Choose"); await selectSource("test:inspector-new@1.0.0");
  assert.equal(await draft().inputValue(), ""); assert.equal(await page.locator("#schema-status").textContent(), "");
  assert.equal((await world.schemaSources()).some(s => s.packageId === "test:inspector-delayed@1.0.0"), true);
  assert.equal((await other.schemaSources()).some(s => s.packageId === "test:inspector-delayed@1.0.0"), false);
  assert.equal(await page.locator('#source-package option[value="test:inspector-delayed@1.0.0"]').count(), 0);
  // A pending source read from the previous world cannot repopulate the new view.
  await page.evaluate(() => holdInspectorRequests()); await page.locator("#source-refresh").click();
  await page.waitForFunction(() => pendingInspectorRequests() > 0); await page.locator("#world").selectOption("1");
  await page.evaluate(() => releaseInspectorRequests()); await selectSource("test:inspector@1.0.0");
  await page.waitForFunction(() => !!document.querySelector('#source-package option[value="test:inspector-ui@1.0.0"]'));
  // Connection changes discard pending UI work; the install is never replayed.
  const disconnected = "package test:inspector-disconnected@1.0.0; component marker {}";
  await draft().fill(disconnected); await page.evaluate(() => holdInspectorRequests()); await page.locator("#schema-install").click();
  await page.waitForFunction(() => pendingInspectorRequests() > 0); await page.locator("#disconnect").click(); await page.evaluate(() => releaseInspectorRequests());
  await connect(schemaToken, false, true); await chooseSchemas(); await selectSource("test:inspector@1.0.0");
  assert.equal(await draft().inputValue(), ""); assert.equal((await world.schemaSources()).some(s => s.packageId === "test:inspector-disconnected@1.0.0"), false);
  for (let i = 1; i < 16; i++) await page.locator("#schema-add").click();
  assert.equal(await draft().count(), 16); assert.equal(await page.locator("#schema-add").isEnabled(), false);
  await page.locator("#schema-drafts button").last().click(); assert.equal(await page.locator("#schema-add").isEnabled(), true);
  await page.setViewportSize({ width: 360, height: 800 }); assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  console.log("Schema workflows: canonical source/copy, explicit capability, immutable conflicts, syntax/dependencies, atomic batch, dynamic editing, world/connection fencing passed.");
}
