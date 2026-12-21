import { openWindow, instanceAction, selectWorld, resetLayout, toggleWindow } from "./menus.mjs";
import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { once } from "node:events";
import { tmpdir } from "node:os";
import path from "node:path";
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { chromium } from "playwright";
import { Client } from "@framework/world-sdk";
import { formatComponent, parseComponent } from "../dist/values.js";
import { runSchemaWorkflows } from "./schema-workflows.mjs";
import { runEntityActions } from "./entity-actions.mjs";
import { runRelationships } from "./relationships.mjs";
import { runRuntimeControls } from "./runtime-controls.mjs";
import { runInvocation } from "./invocation.mjs";
import { runEvents } from "./events.mjs";
import { runStreams } from "./streams.mjs";
import { configureNats } from "../../../tools/testing/nats.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const executable = name => path.join(root, "target/debug", name + (process.platform === "win32" ? ".exe" : ""));
execFileSync("cargo", ["build", "--locked", "-p", "framework-runtime", "--bin", "framework-runtime"], { cwd: root, stdio: "inherit" });
const directory = await mkdtemp(path.join(tmpdir(), "framework-inspector-runtime-"));
const children = [];
async function start(file, args) {
  const child = spawn(file, args, { cwd: root, stdio: ["pipe", "pipe", "inherit"] }); children.push(child);
  return await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("Host startup timeout")), 20000);
    child.once("error", error => { clearTimeout(timer); reject(error); });
    child.once("exit", code => { clearTimeout(timer); reject(new Error(`Host exited: ${code}`)); });
    const output = createInterface({ input: child.stdout });
    output.once("line", line => { clearTimeout(timer); output.close(); child.stdout.resume(); resolve(line.trim()); });
  });
}
let browser, client, broker;
try {
  const origin = await start(process.execPath, [path.join(root, "apps/inspector/server.mjs"), "--listen", "127.0.0.1:0"]);
  const credentials = [
    ["inspector-native-test-credential-00000001", "native", ["read", "write", "install-schema", "execute", "lifecycle", "invoke"]],
    ["inspector-browser-invoke-credential-0001", "browser", ["read", "write", "invoke"]],
    ["inspector-browser-lifecycle-credential-01", "browser", ["read", "write", "lifecycle"]],
    ["inspector-browser-schema-credential-00001", "browser", ["read", "write", "install-schema"]],
    ["inspector-browser-write-credential-000001", "browser", ["read", "write"]],
    ["inspector-browser-read-credential-0000001", "browser", ["read"]],
  ].map(([token, kind, capabilities]) => ({ token, kind, capabilities, worlds: [1, 2] }));
  const config = path.join(directory, "runtime.json");
  const schema = path.join(root, "apps/inspector/tests/fixtures/runtime.framework");
  await writeFile(config, JSON.stringify({
    version: 1, listen: "127.0.0.1:0", data_dir: "data", credentials,
    worlds: [{ schemas: [schema] }, { schemas: [schema] }], network: { allowed_origins: [origin] },
  }));
  broker = await configureNats(executable("framework-runtime"), config);
  const url = await start(executable("framework-runtime"), ["serve", "--config", config, "--shutdown-stdin"]);
  const health = await fetch(new URL("/health",url.replace("ws://", "http://")));
  assert.equal(health.status, 200); assert.equal((await health.json()).status, "ready");
  for (const route of ["/sdk/node.js", "/Cargo.toml", "/app/main.ts", "/sdk/client.js/extra", "/missing"]) assert.equal((await fetch(origin + route)).status, 404);
  const pageResponse = await fetch(origin); assert.equal(pageResponse.headers.get("cache-control"), "no-store");
  client = await Client.connect(url, "inspector-native-test-credential-00000001", { capabilities: [0, 1, 2, 3, 4, 5] });
  const world = await client.world(1n), other = await client.world(2n), counter = "test:inspector@1.0.0/counter", algebra = "test:inspector@1.0.0/algebra";
  // Seed the independently running app exclusively through the public SDK contract.
  for (const [target, value] of [[world, 18446744073709551615n], [other, 7n]]) {
    const entity = await target.createEntity(); assert.equal(entity.id, 1n);
    await target.setComponent(entity, counter, { value, label: "<img src=x onerror=alert(1)>" });
    await target.attachBehaviour(entity, "test:inspector@1.0.0/worker");
  }
  const notation = { alias: "18446744073709551615", record: { x: "Infinity" }, mode: "active", access: ["write", "read"], choice: { case: "count", value: "1" }, optional: { some: null }, result: { ok: "99" }, bytes: "00ff", items: ["-9223372036854775808"], pair: [123, "text"], owner: "1", content: "00".repeat(32), worker: { entity: "1", typeId: "test:inspector@1.0.0/worker" }, service: { typeId: "test:inspector@1.0.0/helper" }, number: "NaN" };
  const parsed = parseComponent(world, algebra, JSON.stringify(notation));
  const roundtrip = JSON.parse(formatComponent(world, algebra, world.codec.decodeComponent(algebra, world.codec.encodeComponent(algebra, parsed))));
  assert.deepEqual(roundtrip, { ...notation, access: ["read", "write"] });
  const alternatives = { ...notation, optional: { some: { some: "0" } }, result: { error: "failure" }, choice: { case: "empty", value: null }, number: "-0", record: { x: "-Infinity" } };
  assert.deepEqual(JSON.parse(formatComponent(world, algebra, parseComponent(world, algebra, JSON.stringify(alternatives)))), { ...alternatives, access: ["read", "write"] });
  assert.equal(Object.is(parseComponent(world, algebra, JSON.stringify(alternatives)).number, -0), true);
  for (const bad of [{ ...notation, alias: 18446744073709551615 }, { ...notation, bytes: "FF" }, { ...notation, unexpected: 1 }, { ...notation, optional: { some: 1 } }, { ...notation, pair: [] }]) assert.throws(() => parseComponent(world, algebra, JSON.stringify(bad)));
  browser = await chromium.launch({ headless: true, ...(process.env.FRAMEWORK_BROWSER_CHANNEL ? { channel: process.env.FRAMEWORK_BROWSER_CHANNEL } : {}) });
  const context = await browser.newContext({ viewport: { width: 1280, height: 1000 } }); const page = await context.newPage(); const errors = []; page.on("pageerror", e => errors.push(e.message));
  // Hold real outbound traffic to switch selection while a subscription is in flight.
  await page.addInitScript(() => {
    const send = WebSocket.prototype.send; let hold = false, pending = [];
    globalThis.holdInspectorRequests = () => { hold = true; };
    globalThis.pendingInspectorRequests = () => pending.length;
    globalThis.releaseInspectorRequests = () => { hold = false; const queued = pending; pending = []; for (const [socket, data] of queued) if (socket.readyState === WebSocket.OPEN) send.call(socket, data); };
    WebSocket.prototype.send = function(data) { if (hold) pending.push([this, data]); else send.call(this, data); };
  });
  await page.goto(origin);
  const waitText = async (selector, text) => {
    try { await page.waitForFunction(([selector, text]) => document.querySelector(selector)?.textContent.includes(text), [selector, text]); }
    catch (error) { console.error("Inspector text timeout:", selector, text, await page.locator(selector).textContent(), "status:", await page.locator("#status").textContent(), "message:", await page.locator("#message").textContent(), errors); throw error; }
  };
  const waitValue = async text => {
    try { await page.waitForFunction(text => document.querySelector("#editor").value.includes(text), text); }
    catch (error) { console.error("Editor UI:", await page.locator("#message").textContent(), await page.locator("#edit-status").textContent(), await page.locator("#status").textContent(), "Page errors:", errors); throw error; }
  };
  const connect = async (token, readOnly = false, install = false, lifecycle = false, invoke = false) => {
    await page.locator("#endpoint").fill(url); await page.locator("#credential").fill(token); await page.locator("#readonly").setChecked(readOnly);
    if (!readOnly) { await page.locator("#allow-install").setChecked(install); await page.locator("#allow-lifecycle").setChecked(lifecycle); await page.locator("#allow-invoke").setChecked(invoke); }
    await page.locator("#connect").click();
    try { await waitText("#message", "Connected. Choose"); } catch (error) { console.error("Connection UI:", await page.locator("#message").textContent(), "Page errors:", errors); throw error; }
    assert.equal(await page.locator("#credential").inputValue(), "");
  };
  await connect("inspector-browser-write-credential-000001");
  assert.equal(await page.locator("#world option").count(), 2);
  const pagination = await page.evaluate(async () => {
    const { PagedList } = await import("/app/paged-list.js");
    const fixture = document.createElement("div"), input = document.createElement("input"), list = document.createElement("div");
    fixture.append(input, list); document.body.append(fixture);
    const pages = new PagedList(input, list, (item, query) => item.includes(query), item => {
      const row = document.createElement("div"); row.textContent = item; return row;
    });
    pages.set(Array.from({ length: 205 }, (_, i) => `row-${i + 1}`));
    const first = [list.children.length, list.firstChild.textContent];
    fixture.querySelector('[aria-label="Next page"]').click();
    const second = [list.children.length, list.firstChild.textContent];
    fixture.querySelector('[aria-label="Next page"]').click();
    const last = [list.children.length, list.firstChild.textContent];
    input.value = "row-205"; input.dispatchEvent(new Event("input"));
    const search = [list.children.length, list.firstChild.textContent]; fixture.remove();
    return { first, second, last, search };
  });
  assert.deepEqual(pagination, { first: [100, "row-1"], second: [100, "row-101"], last: [5, "row-201"], search: [1, "row-205"] });
  assert.equal(await page.locator("#connection").isVisible(), false);
  assert.equal(await page.locator("#worlds").isVisible(), true);
  assert.equal(await page.locator("#entities").isVisible(), true);
  assert.equal(await page.locator("#entity-inspector").isVisible(), true);
  assert.equal(await page.locator("#inspector-title").isVisible(), false);
  assert.equal(await page.locator("#editor-menus").isVisible(), true);
  assert.equal(await page.locator("#workspace .toolbar").count(), 0);
  assert.equal(await page.locator("#refresh").isVisible(), false);
  await page.locator("#instance-menu summary").click();
  assert.equal(await page.locator("#refresh").isVisible(), true);
  await page.locator("#window-dropdown summary").click();
  assert.equal(await page.locator("#refresh").isVisible(), false);
  assert.equal(await page.locator('[data-view="entities"]').getAttribute("aria-pressed"), "true");
  await toggleWindow(page, "entities");
  assert.equal(await page.locator('[data-view="entities"]').getAttribute("aria-pressed"), "false");
  assert.equal(await page.locator("#entities").isVisible(), false);
  await toggleWindow(page, "entities");
  assert.equal(await page.locator('[data-view="entities"]').getAttribute("aria-pressed"), "true");
  assert.equal(await page.locator("#entities").isVisible(), true);
  await resetLayout(page);
  await page.locator("#window-dropdown summary").focus();
  await page.keyboard.press("Enter");
  assert.equal(await page.locator("#window-menu").isVisible(), true);
  await page.keyboard.press("Escape");
  assert.equal(await page.locator("#window-menu").isVisible(), false);
  await page.locator("#world-filter").fill("2");
  assert.equal(await page.locator("#world-list button").count(), 1);
  await page.locator("#world-filter").clear();
  await openWindow(page, "runtime");
  const runtimeTab = page.locator('[data-dock-tab="runtime"]');
  await runtimeTab.dragTo(page.locator('[data-dock-tab="worlds"]'));
  assert.equal(await page.locator('.dock-group').filter({ has: runtimeTab }).locator('[data-dock-tab="worlds"]').count(), 1);
  const entityInspector = page.locator('.dock-group').filter({ has: page.locator('[data-dock-tab="entity-inspector"]') });
  await runtimeTab.dragTo(entityInspector, { targetPosition: { x: 8, y: 120 } });
  assert.equal(await page.locator(".dock-group").count(), 7);
  await page.getByRole("button", { name: "Close Runtime", exact: true }).click();
  assert.equal(await runtimeTab.count(), 0);
  await openWindow(page, "runtime");
  assert.equal(await runtimeTab.count(), 1);
  const runtimeGroup = page.locator('.dock-group').filter({ has: runtimeTab });
  await runtimeGroup.getByRole("button", { name: "Maximize window", exact: true }).click();
  assert.equal(await page.locator(".dock-group").count(), 1);
  await runtimeGroup.getByRole("button", { name: "Restore window", exact: true }).click();
  assert.equal(await page.locator(".dock-group").count(), 6);
  const splitter = page.getByRole("separator").first();
  const previous = await splitter.getAttribute("aria-valuenow");
  await splitter.focus(); await splitter.press(await splitter.getAttribute("aria-orientation") === "vertical" ? "ArrowRight" : "ArrowDown");
  assert.notEqual(await splitter.getAttribute("aria-valuenow"), previous);
  const layout = await page.evaluate(() => localStorage.getItem("framework.inspector.layout.v1"));
  const reopened = await page.context().newPage();
  await reopened.goto(origin);
  assert.equal(await reopened.locator('[data-dock-tab="runtime"]').count(), 1);
  assert.equal(await reopened.evaluate(() => localStorage.getItem("framework.inspector.layout.v1")), layout);
  await reopened.close();
  await resetLayout(page);
  assert.equal(await runtimeTab.count(), 0);
  await page.evaluate(() => holdInspectorRequests());
  await page.getByRole("button", { name: "Entity 1", exact: true }).click();
  await page.waitForFunction(() => pendingInspectorRequests() > 0);
  await page.locator("#component").selectOption(counter);
  await page.evaluate(() => releaseInspectorRequests());
  await waitValue("18446744073709551615");
  await waitText("#attached-components", counter);
  await waitText("#attached-behaviours", "worker");
  const counterSection = page.locator(`.component-section[data-component="${counter}"]`);
  const counterRow = counterSection.locator(".attachment-label");
  const wideField = page.locator('#field-editor [data-field="value"]');
  assert.equal(await counterRow.getAttribute("aria-expanded"), "true");
  assert.equal(await wideField.inputValue(), "18446744073709551615");
  await wideField.fill("18446744073709551616");
  assert.equal(await page.locator("#save").isEnabled(), false);
  assert.equal(await wideField.getAttribute("aria-invalid"), "true");
  await wideField.fill("18446744073709551614");
  assert.equal(JSON.parse(await page.locator("#editor").inputValue()).value, "18446744073709551614");
  await counterRow.click(); assert.equal(await wideField.isVisible(), false);
  await counterRow.click(); assert.equal(await wideField.inputValue(), "18446744073709551614");
  await wideField.fill("18446744073709551615");
  await page.locator("#definition-filter").fill("algebra");
  await page.locator("#definition-list .catalog-row").dblclick();
  await page.locator("#schema-details .schema-reference").filter({ hasText: '"test:inspector@1.0.0/count"' }).click();
  await waitText("#schema-identity", "test:inspector@1.0.0/count");
  await page.locator("#definition-list .catalog-row").dblclick();
  await page.locator("#schema-details .schema-reference").filter({ hasText: '"test:inspector@1.0.0/helper"' }).click();
  await waitText("#schema-identity", "test:inspector@1.0.0/helper");
  await page.locator("#definition-filter").clear();
  await openWindow(page, "entity-inspector");
  await page.locator("#component").selectOption(algebra);
  await waitText("#presence", "Component absent");
  await page.locator("#editor").fill(JSON.stringify(notation).replace('"number":"NaN"', '"number":-0'));
  assert.equal(await page.locator('#field-editor [data-field="alias"]').inputValue(), notation.alias);
  await page.locator('#field-editor [data-field="mode"]').selectOption('"idle"');
  await page.locator('#field-editor [data-field="alias"]').fill("42");
  assert.equal(JSON.parse(await page.locator("#editor").inputValue()).number, "-0");
  await page.locator('#field-editor [data-field="bytes"]').fill("abcd");
  await page.locator('#field-editor [data-field="optional"]').fill("null");
  await page.locator('#field-editor [data-field="number"]').fill("-0");
  const fieldDraft = JSON.parse(await page.locator("#editor").inputValue());
  assert.deepEqual(fieldDraft, { ...notation, access: ["read", "write"], mode: "idle", alias: "42", bytes: "abcd", optional: null, number: "-0" });
  assert.equal(Object.is(parseComponent(world, algebra, JSON.stringify(fieldDraft)).number, -0), true);
  await page.locator("#component").selectOption(counter); await waitValue("18446744073709551615");
  const worker = page.locator('#attached-behaviours .catalog-row');
  await worker.click({ button: "right" });
  await worker.getByRole("button", { name: "Inspect Schema" }).click();
  await waitText("#schema-identity", "test:inspector@1.0.0/worker");
  await page.getByRole("button", { name: "View package source", exact: true }).click();
  await page.waitForFunction(() => document.querySelector("#source-package").value === "test:inspector@1.0.0" && document.querySelector("#source-text").value.includes("behaviour worker"));
  await openWindow(page, "entity-inspector");
  await worker.click({ button: "right" });
  page.once("dialog", dialog => dialog.accept());
  await worker.getByRole("button", { name: "Remove", exact: true }).click();
  await waitText("#attached-behaviours", "No attached behaviours");
  await page.locator("#behaviour-picker summary").click();
  await page.locator("#add-behaviour-type").selectOption("test:inspector@1.0.0/worker");
  await page.locator("#add-behaviour").click();
  await waitText("#attached-behaviours", "worker");
  await page.locator("#definition-filter").fill("marker");
  await page.locator("#definition-list .catalog-row").dragTo(page.getByRole("button", { name: "Entity 1", exact: true }));
  await page.waitForFunction(() => document.querySelector("#component").value.endsWith("/marker"));
  await waitText("#presence", "Component absent");
  await page.locator("#editor").fill('{"label":"dropped"}'); await page.locator("#save").click();
  await waitText("#attached-components", "marker");
  const marker = page.locator('#attached-components [data-type="test:inspector@1.0.0/marker"]');
  await marker.click({ button: "right" }); page.once("dialog", dialog => dialog.accept());
  await marker.getByRole("button", { name: "Remove", exact: true }).click();
  await marker.waitFor({ state: "detached" });
  await page.locator("#definition-filter").fill("helper");
  await page.locator("#definition-list .catalog-row").dragTo(page.locator("#service-list"));
  await waitText("#service-list", "helper");
  await page.locator("#service-filter").fill("unmatched"); await waitText("#service-list", "No matching services");
  await page.locator("#service-filter").clear();
  await page.locator("#definition-filter").fill("tick");
  await page.locator("#definition-list .catalog-row").dragTo(page.locator("#system-list"));
  await waitText("#system-list", "tick");
  await page.locator("#definition-filter").clear();
  await page.locator("#component").selectOption(counter); await waitValue("18446744073709551615");
  assert.equal(await page.locator("img").count(), 0);
  await page.locator('#field-editor [data-field="value"]').fill("12345678901234567890"); await page.locator('#field-editor [data-field="label"]').fill("saved\ntext"); await page.locator("#save").click(); await waitText("#message", "Component saved."); await waitValue("12345678901234567890");
  assert.deepEqual((await world.getComponent(world.entity(1n), counter)).value, { value: 12345678901234567890n, label: "saved\ntext" });
  await page.locator('#field-editor [data-field="value"]').fill("12"); await page.locator('#field-editor [data-field="label"]').fill("draft");
  await world.setComponent(world.entity(1n), counter, { value: 55n, label: "peer" }); await waitText("#edit-status", "Remote value changed");
  assert.match(await page.locator("#editor").inputValue(), /draft/);
  await page.locator("#save").click(); await waitText("#message", "revision_conflict"); assert.match(await page.locator("#editor").inputValue(), /draft/);
  assert.equal((await world.getComponent(world.entity(1n), counter)).value.value, 55n);
  await page.locator("#reload").click(); await waitValue('"55"');
  await selectWorld(page, "2"); await waitText("#message", "Connected. Choose"); await page.getByRole("button", { name: "Entity 1", exact: true }).click(); await waitValue('"7"');
  await page.locator("#editor").fill(JSON.stringify({ value: "8", label: "world two" })); await page.locator("#save").click(); await waitText("#message", "Component saved.");
  assert.equal((await other.getComponent(other.entity(1n), counter)).value.value, 8n); assert.equal((await world.getComponent(world.entity(1n), counter)).value.value, 55n);
  const fresh = await other.createEntity(); await waitText("#entity-list", `Entity ${fresh.id}`);
  await other.installSchemas(["package test:inspector-new@1.0.0; component fresh { value: string }"]); await instanceAction(page, "refresh"); await waitText("#message", "Schema snapshot refreshed");
  await page.locator("#component").selectOption("test:inspector-new@1.0.0/fresh"); await waitText("#presence", "Component absent");
  await page.locator("#editor").fill('{"value":"new schema"}'); await page.locator("#save").click(); await waitText("#message", "Component saved.");
  await other.refreshSchemas(); assert.equal((await other.getComponent(other.entity(1n), "test:inspector-new@1.0.0/fresh")).value.value, "new schema");
  await openWindow(page, "runtime"); await waitText("#instances", "Unavailable"); await waitText("#lifecycle", "Inactive");
  await openWindow(page, "schemas"); await waitText("#schema-list", "inspector-new");
  assert.deepEqual(await page.evaluate(() => [Object.keys(localStorage), sessionStorage.length]), [["framework.inspector.layout.v1"], 0]); assert.equal(page.url(), origin + "/");
  await openWindow(page, "entities"); await openWindow(page, "entity-inspector");
  await mkdir(path.join(root, "apps/inspector/artifacts"), { recursive: true }); await page.screenshot({ path: path.join(root, "apps/inspector/artifacts/desktop.png"), fullPage: true });
  await page.setViewportSize({ width: 360, height: 800 }); assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true); await page.screenshot({ path: path.join(root, "apps/inspector/artifacts/mobile.png"), fullPage: true });
  await instanceAction(page, "disconnect"); assert.equal(await page.locator("#workspace").isVisible(), false); assert.equal(await page.locator("#connection").isVisible(), true); assert.equal(await page.locator("#save").isEnabled(), false);
  await connect("inspector-browser-read-credential-0000001", true); await page.getByRole("button", { name: "Entity 1", exact: true }).click(); await page.locator("#component").selectOption(counter); await waitValue('"55"'); assert.equal(await page.locator("#save").isEnabled(), false); assert.equal(await page.locator("#editor").isEnabled(), false);
  assert.equal(await page.locator('#field-editor [data-field="value"]').isEnabled(), false);
  for (const id of ["entity-create", "entity-delete", "component-remove", "add-component", "add-behaviour"]) assert.equal(await page.locator("#" + id).isEnabled(), false);
  await runSchemaWorkflows({ page, world, other, url, connect, waitText });
  await runEntityActions({ page, world, other, connect, waitText });
  await runRelationships({ page, world, other, connect, waitText });
  await runRuntimeControls({ page, world, other, url, connect, waitText });
  await runInvocation({ page, world, other, url, connect, waitText });
  await runEvents({ page, world, other, url, connect, waitText });
  await runStreams({ page, world, other, connect, waitText });
  // The runtime's full query/instance cap is 128. Browse a larger world without
  // requiring any whole-world snapshots or component-value projection.
  await instanceAction(page, "disconnect");
  const scalePrefix = "test:inspector-scale@1.0.0/";
  const scaleNames = Array.from({ length: 140 }, (_, i) => "n" + String(i).padStart(3, "0"));
  await other.installSchemas([`package test:inspector-scale@1.0.0; ${scaleNames.map(i => `component part-${i} { value: u64 } service service-${i};`).join(" ")}`]);
  await other.refreshSchemas();
  const scaleEntities = [];
  for (const i of scaleNames) { scaleEntities.push(await other.createEntity()); await other.declareService(scalePrefix + "service-" + i); }
  const last = scaleEntities.at(-1);
  for (const i of scaleNames) await other.setComponent(last, scalePrefix + "part-" + i, { value: 18446744073709551615n });
  await connect("inspector-browser-read-credential-0000001", true); await selectWorld(page, "2"); await waitText("#message", "Connected. Choose");
  await openWindow(page, "entities"); await openWindow(page, "services");
  assert.equal(await page.locator("#entity-list button").count(), 100);
  assert.equal(await page.locator("#service-list .catalog-row").count(), 100);
  await page.locator("#entity-list + .list-pagination").getByRole("button", { name: "Next page" }).click();
  await page.getByRole("button", { name: `Entity ${last.id}`, exact: true }).click();
  await page.waitForFunction(() => document.querySelectorAll("#attached-components .component-section").length === 100);
  await page.locator("#attached-components + .list-pagination").getByRole("button", { name: "Next page" }).click();
  await page.locator(`#attached-components [data-type="${scalePrefix}part-n139"]`).waitFor();
  assert.equal(await page.locator("#attached-components .component-section").count(), 40);
  await page.locator("#filter").fill(String(scaleEntities[0].id));
  await page.getByRole("button", { name: `Entity ${scaleEntities[0].id}`, exact: true }).waitFor();
  assert.equal(await page.locator("#entity-title").textContent(), `Entity ${last.id}`, "Changing browse pages preserves selection");
  await page.locator("#service-filter").fill("service-n139");
  await waitText("#service-list", "service-n139"); assert.equal(await page.locator("#service-list .catalog-row").count(), 1);
  await other.deleteEntity(last); await waitText("#entity-title", "Select an entity");
  // An abrupt runtime loss must invalidate retained state and disable all editing.
  children[1].kill(); await waitText("#status", "Continuity lost"); assert.equal(await page.locator("#workspace").isVisible(), false); assert.equal(await page.locator("#save").isEnabled(), false);
  assert.deepEqual(errors, []); console.log("Inspector against framework-runtime app: lossless values, browser editing/conflicts, live discovery, world isolation, reflection refresh, read-only access, disconnect and responsive layout passed.");
} finally {
  client?.close(); await browser?.close();
  for (const child of children) {
    if (child.pid && child.exitCode === null && child.signalCode === null) {
      const exited = once(child, "exit"); child.kill(); await exited;
    }
  }
  if (broker && broker.exitCode === null && broker.signalCode === null) { const exited = once(broker,"exit"); broker.kill(); await exited; }
  const resolved = await realpath(directory), temporary = await realpath(tmpdir());
  assert.equal(path.dirname(resolved), temporary);
  await rm(resolved, { recursive: true });
}
