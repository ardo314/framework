import { openWindow, instanceAction, selectWorld } from "./menus.mjs";
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { register, ready } from "@framework/world-sdk/node";
import { LifecycleAction, Named, Result } from "@framework/world-sdk";
import { formatValue, TEXT_LIMIT } from "../dist/values.js";

const source = `package test:inspector-call@1.0.0;
type count = u64;
type verdict = result<u64, string>;
record payload { count: count, owner: entity-ref, optional: option<option<u64>>, bytes: list<u8>, number: f64 }
interface api {
  echo: func(value: payload) -> payload;
  outcome: func(ok: bool) -> result<u64, string>;
  named: func() -> verdict;
  fail: func() -> u64;
  wait: func() -> u64;
  unit: func();
  oversized: func() -> list<u8>;
  identity: func() -> u64;
}
interface extended implements api;
service worker implements extended { direct: func() -> u64; }
service absent implements api;
behaviour device implements api;
type feed = stream<u64>;
record request { input: option<feed> }
interface streaming {
  input: func(request: request) -> u64;
}
service streaming-worker implements streaming;
system ignored;`;
export async function runInvocation({ page, world, other, url, connect, waitText }) {
  const token = "inspector-browser-invoke-credential-0001", base = "test:inspector-call@1.0.0/", owners = [], calls = [], canceled = [];
  const invokeView = () => openWindow(page, "invocation");
  const select = async (target, method) => { await page.locator("#invoke-target").selectOption(base + target); await page.locator("#invoke-method").selectOption(method); };
  const input = page.locator("#invoke-arguments");
  const outcome = async (text, args = "[]") => { await input.fill(args); await page.locator("#invoke-call").click(); await waitText("#invoke-status", text); };
  const waitUntil = async predicate => { const end = Date.now() + 5000; while (!predicate()) { if (Date.now() > end) throw new Error("Native invocation fixture did not settle"); await new Promise(resolve => setTimeout(resolve, 2)); } };
  const handler = async (context, method, args) => {
    calls.push({ world: context.world.scope.world, method, args });
    if (method === "echo") return args[0];
    if (method === "outcome") return new Result(args[0], args[0] ? 18446744073709551615n : "<img src=x onerror=alert(1)> domain failure");
    if (method === "named") return new Named(base + "verdict", new Result(false, "named domain failure"));
    if (method === "fail") throw new Error("implementation-secret must not be shown");
    if (method === "unit") return [];
    if (method === "oversized") return new Uint8Array(TEXT_LIMIT / 2 + 1);
    if (method === "identity") return context.entity?.id ?? context.world.scope.world;
    if (method === "direct") return context.world.scope.world;
    if (method === "wait") {
      await new Promise(resolve => { if (context.signal.aborted) resolve(); else context.signal.addEventListener("abort", resolve, { once: true }); });
      canceled.push(context.world.scope.world); return 0n;
    }
    throw new Error("unexpected method");
  };
  try {
    for (const w of [world, other]) { await w.installSchemas([source]); await w.refreshSchemas(); }
    await instanceAction(page, "refresh"); await waitText("#message", "Schema snapshot refreshed");
    for (const w of [world, other]) {
      await w.declareService(base + "worker"); await w.declareService(base + "absent"); await w.attachBehaviour(w.entity(1n), base + "device");
      owners.push(await register(w, base + "worker", handler), await register(w, base + "device", handler));
      await w.lifecycle(LifecycleAction.Start); await ready(w);
    }
    assert.throws(() => formatValue(world, { kind: "list", value: { kind: "primitive", value: "u8" } }, new Uint8Array(TEXT_LIMIT / 2 + 1)), /text limit/);
    await page.setViewportSize({ width: 1280, height: 1100 }); await invokeView(); await select("worker", "echo");
    assert.equal(await page.locator("#invoke-call").isEnabled(), false); await waitText("#invoke-origin", base + "api");
    assert.equal(await page.locator(`#invoke-target option[value="${base}ignored"]`).count(), 0);
    await instanceAction(page, "disconnect"); await connect(token); await invokeView(); await select("worker", "echo");
    assert.equal(await page.locator("#invoke-call").isEnabled(), false);
    const denial = await page.evaluate(async ({ url, token, type }) => {
      const sdk = await import("/sdk/index.js"), client = await sdk.Client.connect(url, token, { capabilities: [0, 1] });
      try { await (await client.world(1n)).callable(type).call("direct"); return "unexpected success"; } catch (error) { return error.code; } finally { client.close(); }
    }, { url, token, type: base + "worker" }); assert.equal(denial, "forbidden");
    await instanceAction(page, "disconnect"); await connect(token, false, false, false, true); await invokeView(); await select("worker", "echo");
    assert.equal(await page.locator("#allow-invoke").isEnabled(), false);
    await select("absent", "identity");
    await openWindow(page, "services");
    const serviceRow = page.locator("#service-list .catalog-row").filter({ hasText: base + "worker" });
    await serviceRow.click({ button: "right" }); await serviceRow.getByRole("button", { name: "Invoke Method", exact: true }).click();
    assert.equal(await page.locator("#invoke-target").inputValue(), base + "worker"); assert.equal(calls.length, 0);
    await select("device", "identity"); await page.locator("#invoke-entity").fill("99");
    await openWindow(page, "entities"); await page.getByRole("button", { name: "Entity 1", exact: true }).click();
    const behaviourRow = page.locator(`#attached-behaviours [data-type="${base}device"]`);
    await behaviourRow.click({ button: "right" }); await behaviourRow.getByRole("button", { name: "Invoke Method", exact: true }).click();
    assert.equal(await page.locator("#invoke-target").inputValue(), base + "device"); assert.equal(await page.locator("#invoke-entity").inputValue(), "1"); assert.equal(calls.length, 0);
    await select("worker", "echo");
    const payload = { count: "18446744073709551615", owner: "1", optional: { some: null }, bytes: "00ff", number: "-0" };
    await input.fill(JSON.stringify([payload])); await instanceAction(page, "refresh"); await waitText("#message", "Schema snapshot refreshed"); assert.equal(await input.inputValue(), JSON.stringify([payload]));
    await outcome("Completed · finite result", JSON.stringify([payload])); assert.deepEqual(JSON.parse(await page.locator("#invoke-result").textContent()), payload);
    const count = calls.length; await outcome("Input error", JSON.stringify([{ ...payload, count: 1 }])); assert.equal(calls.length, count); assert.match(await input.inputValue(), /"count":1/);
    await select("worker", "outcome"); await outcome("Application result: error arm", "[false]"); assert.equal(await page.locator("#invoke-status").getAttribute("data-kind"), "domain");
    await waitText("#invoke-result", "domain failure"); assert.equal(await page.locator("#invoke-result img").count(), 0);
    await outcome("Application result: ok arm", "[true]"); assert.deepEqual(JSON.parse(await page.locator("#invoke-result").textContent()), { ok: "18446744073709551615" });
    await select("worker", "named"); await outcome("Application result: error arm"); await waitText("#invoke-result", "named domain failure");
    await select("worker", "fail"); await outcome("Framework failure (implementation_error)"); assert.equal(await page.locator("#invoke-status").getAttribute("data-kind"), "framework"); assert.doesNotMatch(await page.locator("#invoke-status").textContent(), /implementation-secret/);
    await select("worker", "unit"); await outcome("Completed · no result"); assert.equal(await page.locator("#invoke-result").textContent(), "[]");
    await select("worker", "oversized"); await outcome("Call completed; result display failed"); assert.equal(await page.locator("#invoke-status").getAttribute("data-kind"), "display");
    await select("device", "identity"); await page.locator("#invoke-entity").fill("1"); await outcome("Completed · finite result"); assert.equal(await page.locator("#invoke-result").textContent(), '"1"');
    await page.locator("#invoke-entity").fill("18446744073709551615"); await outcome("Framework failure");
    await select("absent", "identity"); await outcome("Framework failure");
    await select("streaming-worker", "input"); await waitText("#invoke-status", "Stream-bearing method."); assert.equal(await page.locator("#invoke-call").isEnabled(), true);
    await select("worker", "wait"); let waiting = calls.filter(c => c.method === "wait").length;
    await page.locator("#invoke-call").click(); await waitUntil(() => calls.filter(c => c.method === "wait").length > waiting); await page.locator("#invoke-cancel").click(); await waitText("#invoke-status", "Call canceled"); await waitUntil(() => canceled.length > 0);
    await page.locator("#invoke-deadline").fill("100"); await outcome("Framework failure (deadline_exceeded)"); await page.locator("#invoke-deadline").fill("30000");
    // Target changes cancel the old call and must not overwrite a newer successful result.
    waiting = calls.filter(c => c.method === "wait").length; await page.locator("#invoke-call").click(); await waitUntil(() => calls.filter(c => c.method === "wait").length > waiting);
    await select("worker", "direct"); await outcome("Completed · finite result"); assert.equal(await page.locator("#invoke-result").textContent(), '"1"');
    await select("worker", "wait"); waiting = calls.filter(c => c.method === "wait").length; await page.locator("#invoke-call").click(); await waitUntil(() => calls.filter(c => c.method === "wait").length > waiting);
    await selectWorld(page, "2"); await select("worker", "direct"); await outcome("Completed · finite result"); assert.equal(await page.locator("#invoke-result").textContent(), '"2"');
    await select("worker", "wait"); waiting = calls.filter(c => c.method === "wait").length; await page.locator("#invoke-call").click(); await waitUntil(() => calls.filter(c => c.method === "wait").length > waiting);
    await instanceAction(page, "disconnect"); const afterDisconnect = calls.length;
    await connect(token, false, false, false, true); await invokeView(); await select("worker", "direct"); await outcome("Completed · finite result");
    assert.equal(calls.slice(afterDisconnect).filter(c => c.method === "wait").length, 0);
    await page.screenshot({ path: fileURLToPath(new URL("../artifacts/invocation.png", import.meta.url)), fullPage: true });
    await page.setViewportSize({ width: 360, height: 800 }); assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    await instanceAction(page, "disconnect"); await connect(token, true); await invokeView(); await select("worker", "direct"); assert.equal(await page.locator("#invoke-call").isEnabled(), false);
    console.log("Invocation: dynamic/inherited reflection, finite values, domain/framework failures, permissions, behavior targeting, stream detection, deadline/cancel and context fencing passed.");
  } finally { for (const owner of owners) await owner.unregister(); await world.lifecycle(LifecycleAction.Stop); await other.lifecycle(LifecycleAction.Stop); }
}
