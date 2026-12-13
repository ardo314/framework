import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { register, ready, reportLifecycle } from "@framework/world-sdk/node";
import { LifecycleAction, PluginState, WorldState } from "@framework/world-sdk";

export async function runRuntimeControls({ page, world, other, url, connect, waitText }) {
  const token = "inspector-browser-lifecycle-credential-01", base = "test:inspector-runtime@1.0.0/";
  const runtime = () => page.locator('[data-view="runtime"]').click();
  const row = (kind, type, entity) => page.locator(`#runtime-instances [data-kind="${kind}"][data-type="${type}"]${entity === undefined ? "" : `[data-entity="${entity}"]`}`);
  const waitRow = (kind, type, entity, present = true) => page.waitForFunction(({ kind, type, entity, present }) => !![...document.querySelectorAll("#runtime-instances [data-kind]")].find(e => e.dataset.kind === kind && e.dataset.type === type && (entity === undefined || e.dataset.entity === entity)) === present, { kind, type, entity: entity === undefined ? undefined : String(entity), present });
  const confirm = async (button, accept, expected) => { const dialog = page.waitForEvent("dialog"), click = button.click(); const prompt = await dialog; assert.ok(prompt.message().includes(expected), prompt.message()); if (accept) await prompt.accept(); else await prompt.dismiss(); await click; };
  const declare = async (kind, type, entity = 1n) => {
    await page.locator("#runtime-kind").selectOption(kind); await page.locator("#runtime-type").selectOption(type);
    if (kind === "behaviour") await page.locator("#runtime-entity").fill(String(entity));
    await page.locator("#runtime-declare").click(); await waitText("#runtime-status", "Instance declared"); await page.waitForFunction(() => !document.querySelector("#runtime-declare").disabled);
    await waitRow(kind, type, kind === "behaviour" ? entity : undefined);
  };
  await page.setViewportSize({ width: 1280, height: 1100 }); await runtime();
  for (const id of ["runtime-declare", "runtime-start", "runtime-pause", "runtime-stop"]) assert.equal(await page.locator("#" + id).isEnabled(), false);
  await page.locator("#disconnect").click(); await connect(token); await runtime();
  assert.equal(await page.locator("#runtime-start").isEnabled(), false);
  const denial = await page.evaluate(async ({ url, token }) => {
    const sdk = await import("/sdk/index.js"), client = await sdk.Client.connect(url, token, { capabilities: [0, 1] });
    try { await (await client.world(1n)).lifecycle(sdk.LifecycleAction.Start); return "unexpected success"; } catch (error) { return error.code; } finally { client.close(); }
  }, { url, token }); assert.equal(denial, "forbidden");
  // A reflection refresh must replace the old instance subscription before new types appear.
  await world.installSchemas(["package test:inspector-runtime@1.0.0; behaviour worker {} service helper; system tick;"]);
  await world.refreshSchemas(); await page.locator("#refresh").click(); await waitText("#message", "Schema snapshot refreshed");
  await declare("behaviour", base + "worker"); await declare("behaviour", base + "worker");
  assert.equal((await world.instances()).behaviours.filter(i => i.address.typeId === base + "worker").length, 1);
  await declare("service", base + "helper"); await declare("system", base + "tick");
  await waitText("#runtime-instances", "Unavailable"); assert.equal((await other.instances()).services.some(i => i.typeId === base + "helper"), false);
  // The installation callback also fences the feed before decoding new instance types.
  await page.locator("#disconnect").click(); await connect("inspector-browser-schema-credential-00001", false, true);
  await page.locator('[data-view="schemas"]').click();
  await page.locator(".schema-draft").fill("package test:inspector-runtime-ui@1.0.0; service helper;");
  await page.locator("#schema-install").click(); await waitText("#schema-status", "Installed 1 package source(s)"); await world.refreshSchemas();
  await runtime(); await declare("service", "test:inspector-runtime-ui@1.0.0/helper");
  await confirm(row("service", "test:inspector-runtime-ui@1.0.0/helper").getByRole("button"), true, "world 1");
  await waitRow("service", "test:inspector-runtime-ui@1.0.0/helper", undefined, false);
  await page.locator("#runtime-kind").selectOption("behaviour"); await page.locator("#runtime-type").selectOption(base + "worker");
  await page.locator("#runtime-entity").fill("18446744073709551615"); await page.locator("#runtime-declare").click(); await waitText("#runtime-status", "Framework error");
  assert.equal(await page.locator("#runtime-entity").inputValue(), "18446744073709551615");
  await page.locator("#runtime-entity").fill("18446744073709551616"); assert.equal(await page.locator("#runtime-declare").isEnabled(), false);
  await page.locator("#runtime-entity").fill("1");
  const owners = []; try {
    for (const name of ["worker", "helper", "tick"]) owners.push(await register(world, base + name, () => undefined));
    await waitText("#runtime-instances", "Available"); await waitText("#runtime-reports", "Pending");
    for (const [kind, name, entity] of [["behaviour", "worker", 1n], ["service", "helper"], ["system", "tick"]]) {
      await confirm(row(kind, base + name, entity).getByRole("button"), true, "world 1"); await waitText("#runtime-status", "in_use");
      assert.equal(await row(kind, base + name, entity).count(), 1);
    }
    await page.locator("#disconnect").click(); await connect(token, false, false, true); await runtime(); await waitText("#runtime-state", "Inactive");
    assert.equal(await page.locator("#allow-lifecycle").isEnabled(), false); assert.equal(await page.locator("#runtime-pause").isEnabled(), false);
    await page.locator("#runtime-start").click(); await waitText("#runtime-state", "Running"); assert.equal((await world.lifecycle()).state, WorldState.Running);
    await waitText("#runtime-reports", "Pending"); await ready(world); await waitText("#runtime-reports", "Ready");
    await reportLifecycle(world, await world.lifecycle(), PluginState.Failed, "<img src=x onerror=alert(1)> cooperative failure");
    await waitText("#runtime-reports", "cooperative failure"); assert.equal(await page.locator("#runtime-reports img").count(), 0);
    await page.locator("#runtime-pause").click(); await waitText("#runtime-state", "Paused"); assert.equal(await page.locator("#runtime-start").textContent(), "Resume");
    await page.locator("#runtime-start").click(); await waitText("#runtime-state", "Running");
    await confirm(page.locator("#runtime-stop"), false, "cooperative stop in world 1"); assert.equal((await world.lifecycle()).state, WorldState.Running);
    await confirm(page.locator("#runtime-stop"), true, "data and declarations remain intact"); await waitText("#runtime-state", "Inactive");
    assert.ok((await world.instances()).systems.some(i => i.typeId === base + "tick"));
    // Peer transitions update the same lifecycle view and readiness is independent.
    await world.lifecycle(LifecycleAction.Start); await waitText("#runtime-state", "Running"); await world.lifecycle(LifecycleAction.Pause); await waitText("#runtime-state", "Paused");
    await world.lifecycle(LifecycleAction.Stop); await waitText("#runtime-state", "Inactive");
    // The runtime resolves races: a held pause cannot apply after a peer stops.
    await page.locator("#runtime-start").click(); await waitText("#runtime-state", "Running");
    await page.evaluate(() => holdInspectorRequests()); await page.locator("#runtime-pause").click(); await page.waitForFunction(() => pendingInspectorRequests() > 0);
    await world.lifecycle(LifecycleAction.Stop); await waitText("#runtime-state", "Inactive"); await page.evaluate(() => releaseInspectorRequests());
    await waitText("#runtime-status", "Framework error"); assert.equal((await world.lifecycle()).state, WorldState.Inactive);
  } finally { for (const owner of owners) await owner.unregister(); }
  for (const [kind, name, entity] of [["behaviour", "worker", 1n], ["service", "helper"], ["system", "tick"]]) {
    await confirm(row(kind, base + name, entity).getByRole("button"), false, "world 1"); await waitRow(kind, base + name, entity);
    await confirm(row(kind, base + name, entity).getByRole("button"), true, "world 1"); await waitRow(kind, base + name, entity, false);
  }
  // Hold a declaration while switching worlds: only the captured world changes.
  await page.locator("#runtime-kind").selectOption("service"); await page.locator("#runtime-type").selectOption(base + "helper");
  await page.evaluate(() => holdInspectorRequests()); await page.locator("#runtime-declare").click(); await page.waitForFunction(() => pendingInspectorRequests() > 0);
  await page.locator("#world").selectOption("2"); await page.evaluate(() => releaseInspectorRequests()); await waitText("#message", "Connected. Choose");
  assert.equal((await world.instances()).services.some(i => i.typeId === base + "helper"), true); assert.equal((await other.instances()).services.some(i => i.typeId === base + "helper"), false);
  assert.equal(await row("service", base + "helper").count(), 0);
  // Hold a lifecycle request while changing worlds; it cannot repaint the new state.
  await page.locator("#runtime-start").click(); await waitText("#runtime-state", "Running");
  await page.evaluate(() => holdInspectorRequests()); await page.locator("#runtime-pause").click(); await page.waitForFunction(() => pendingInspectorRequests() > 0);
  await page.locator("#world").selectOption("1"); await page.evaluate(() => releaseInspectorRequests()); await waitText("#runtime-state", "Inactive");
  assert.equal((await other.lifecycle()).state, WorldState.Paused); assert.equal((await world.lifecycle()).state, WorldState.Inactive);
  await page.evaluate(() => holdInspectorRequests()); await page.locator("#runtime-start").click(); await page.waitForFunction(() => pendingInspectorRequests() > 0);
  await page.locator("#disconnect").click(); await page.evaluate(() => releaseInspectorRequests());
  await connect(token, false, false, true); await runtime(); await waitText("#runtime-state", "Inactive"); assert.equal((await world.lifecycle()).state, WorldState.Inactive);
  await page.screenshot({ path: fileURLToPath(new URL("../artifacts/runtime-controls.png", import.meta.url)), fullPage: true });
  await page.setViewportSize({ width: 360, height: 800 }); assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  console.log("Runtime controls: dynamic declarations, ownership rejection, explicit lifecycle capability, cooperative state/reports, read-only and delayed world changes passed.");
}
