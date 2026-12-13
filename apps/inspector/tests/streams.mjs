import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { registerStreaming, ready } from "@framework/world-sdk/node";
import { LifecycleAction, Named, Result, Some } from "@framework/world-sdk";

const longField = "field" + "x".repeat(507);
const source = `package test:inspector-streams@1.0.0;
interface api {
  type numbers = stream<u64>;
  record request { input: option<numbers>, label: string }
  record reading { count: u64, owner: entity-ref, bytes: list<u8>, optional: option<option<u64>>, result: result<u64,string> }
  input: func(request: request) -> u64;
  output: func() -> numbers;
  duplex: func(input: numbers) -> numbers;
  nested-input: func(input: stream<numbers>) -> u64;
  nested-output: func() -> stream<numbers>;
  failure: func() -> numbers;
  payloads: func() -> stream<reading>;
  record wide { ${longField}: u8 }
  oversized: func() -> stream<list<wide>>;
  oversized-result: func() -> tuple<list<wide>,numbers>;
  verdict: func(ok: bool) -> result<numbers,string>;
  many: func() -> numbers;
  idle: func() -> numbers;
  stalled-input: func(input: numbers) -> u64;
  progress: func() -> u64;
}
service worker implements api;
service absent implements api;
behaviour device implements api;`;

export async function runStreams({ page, world, other, connect, waitText }) {
  const base = "test:inspector-streams@1.0.0/", owners = [], tasks = [], failures = [], progress = new Map(), calls = [];
  const waitUntil = async predicate => { const end = Date.now() + 5000; while (!predicate()) { if (Date.now() > end) throw new Error("Native stream fixture did not settle"); await new Promise(resolve => setTimeout(resolve, 2)); } };
  const detach = (context, work) => { const task = work().catch(error => { if (!context.signal.aborted && context.streams.reason === undefined) failures.push(String(error)); }); tasks.push(task); };
  const handler = async (context, method, args) => {
    if (method === "progress") return BigInt(progress.get(context.world.scope.world) ?? 0);
    calls.push({ world: context.world.scope.world, method, entity: context.entity?.id });
    const scope = context.streams;
    if (method === "idle") return new Named(base + "api/numbers", 1n);
    if (method === "stalled-input") return 0n;
    if (method === "verdict") {
      if (!args[0]) return new Result(false, "application failure");
      detach(context, async () => { const sender = await scope.sender(1n); await sender.send(42n); await sender.close(); }); return new Result(true, new Named(base + "api/numbers", 1n));
    }
    if (method === "oversized-result") return [Array.from({ length: 4000 }, () => new Named(base + "api/wide", { [longField]: 0 })), new Named(base + "api/numbers", 1n)];
    if (method === "input") { let sum = 0n; const input = args[0].value.input; if (input) for await (const n of await scope.receiver(input.value.value)) sum += n; return sum; }
    if (method === "nested-input") { let sum = 0n; for await (const id of await scope.receiver(args[0])) for await (const n of await scope.receiver(id.value)) sum += n; return sum; }
    if (method === "duplex") {
      detach(context, async () => { const sender = await scope.sender(1n); for await (const n of await scope.receiver(args[0].value)) await sender.send(n * 2n); await sender.close(); });
      return new Named(base + "api/numbers", 1n);
    }
    if (method === "nested-output") {
      detach(context, async () => { const outer = await scope.sender(1n); await outer.send(new Named(base + "api/numbers", 2n)); await outer.close(); const child = await scope.sender(2n); await child.send(99n); await child.close(); }); return 1n;
    }
    if (method === "payloads") {
      detach(context, async () => { const sender = await scope.sender(1n); await sender.send(new Named(base + "api/reading", { count: 18446744073709551615n, owner: context.world.entity(1n), bytes: new Uint8Array([0,255]), optional: new Some(new Some(0n)), result: new Result(false, "<img src=x onerror=alert(1)> data") })); await sender.close(); }); return 1n;
    }
    if (method === "failure") {
      detach(context, async () => { const sender = await scope.sender(1n); await sender.send(7n); await sender.fail("<img src=x> producer failed"); }); return new Named(base + "api/numbers", 1n);
    }
    if (method === "oversized") {
      detach(context, async () => { const sender = await scope.sender(1n); await sender.send(Array.from({ length: 600 }, () => new Named(base + "api/wide", { [longField]: 0 }))); await sender.close(); }); return 1n;
    }
    if (method === "output" || method === "many") {
      progress.set(context.world.scope.world, 0);
      detach(context, async () => { const sender = await scope.sender(1n); for (let i = 0n; i < (method === "many" ? 120n : 20n); i++) { await sender.send(i); progress.set(context.world.scope.world, Number(i + 1n)); } await sender.close(); }); return new Named(base + "api/numbers", 1n);
    }
    throw new Error("Unexpected stream method");
  };
  const channel = (direction, id = 1) => page.locator(`#stream-channels [data-direction="${direction}"][data-handle="${id}"]`);
  const select = async (method, target = "worker") => { await page.locator("#invoke-target").selectOption(base + target); await page.locator("#invoke-method").selectOption(method); };
  const start = async (args = "[]") => { await page.locator("#invoke-arguments").fill(args); await page.locator("#invoke-call").click(); await waitText("#stream-status", "Stream scope admitted"); };
  const send = async (value, id = 1) => { const input = channel("input", id); await input.locator("textarea").fill(value); await input.getByRole("button", { name: "Send item", exact: true }).click(); await page.waitForFunction(([id]) => document.querySelector(`[data-direction="input"][data-handle="${id}"] p`).textContent.includes("Item accepted"), [String(id)]); };
  const close = async (id = 1) => { await channel("input", id).getByRole("button", { name: "Close input" }).click(); };
  const read = async (count, id = 1) => { await channel("output", id).getByRole("button", { name: "Read next" }).click(); await page.waitForFunction(n => document.querySelectorAll("#stream-log > pre").length === n, count); };
  const eof = async (id = 1) => { await channel("output", id).getByRole("button", { name: "Read next" }).click(); await page.waitForFunction(id => document.querySelector(`[data-direction="output"][data-handle="${id}"] p`).textContent.includes("EOF consumed"), String(id)); };
  const ended = () => waitText("#stream-status", "Stream scope ended: completed");
  try {
    await page.locator("#disconnect").click();
    for (const w of [world, other]) { await w.installSchemas([source]); await w.refreshSchemas(); await w.declareService(base + "worker"); await w.declareService(base + "absent"); await w.attachBehaviour(w.entity(1n), base + "device"); owners.push(await registerStreaming(w, base + "worker", handler), await registerStreaming(w, base + "device", handler)); await w.lifecycle(LifecycleAction.Start); await ready(w); }
    await connect("inspector-browser-invoke-credential-0001", false, false, false, true); await page.setViewportSize({ width: 1280, height: 1100 }); await page.locator('[data-view="invocation"]').click();
    await select("input"); await waitText("#invoke-origin", base + "api");
    const count = calls.length; await page.locator("#invoke-arguments").fill('[{"input":{"some":{"stream":"0"}},"label":"bad"}]'); await page.locator("#invoke-call").click(); await waitText("#invoke-status", "Input error"); assert.equal(calls.length, count);
    await start('[{"input":{"some":{"stream":"1"}},"label":"sum"}]');
    await channel("input").locator("textarea").fill("3"); await channel("input").getByRole("button", { name: "Send item", exact: true }).click(); await waitText("#stream-channels", "Item error"); assert.equal(await channel("input").locator("textarea").inputValue(), "3");
    await send('"18446744073709551615"'); await close(); await ended(); assert.equal(await page.locator("#invoke-result").textContent(), '"18446744073709551615"');
    await select("output"); await start(); await waitText("#invoke-status", "Method returned"); await waitUntil(() => progress.get(1n) === 8); assert.equal(await page.locator("#stream-log > pre").count(), 0); assert.equal(await page.locator("#invoke-cancel").isEnabled(), true);
    await read(1); await waitUntil(() => progress.get(1n) === 9);
    await page.locator("#refresh").click(); await waitText("#message", "Schema snapshot refreshed"); assert.equal(await page.locator("#invoke-cancel").isEnabled(), true); assert.equal(await page.locator("#stream-log > pre").count(), 1, "Same-target reflection refresh preserves active streams and output");
    for (let i = 2; i <= 20; i++) await read(i); await eof(); await ended();
    assert.deepEqual(await page.locator("#stream-log > pre").allTextContents(), Array.from({ length: 20 }, (_, i) => `Output 1\n"${i}"`));
    await select("duplex"); await start('[{"stream":"1"}]'); for (const n of [1,2,3]) await send(`"${n}"`); await close(); for (let i = 1; i <= 3; i++) await read(i); await eof(); await ended(); assert.match(await page.locator("#stream-log").textContent(), /"6"/);
    await select("nested-input"); await start('[{"stream":"1"}]'); await send('{"stream":"2"}');
    await channel("input").getByRole("button", { name: "Send item", exact: true }).click(); await waitText("#stream-channels", "Duplicate/retired handle");
    await close(); await send('"101"', 2); await close(2); await ended(); assert.equal(await page.locator("#invoke-result").textContent(), '"101"');
    await select("nested-output"); await start(); await read(1); await eof(); await read(2, 2); await eof(2); await ended(); assert.match(await page.locator("#stream-log").textContent(), /"99"/);
    await select("payloads"); await start(); await read(1); await eof(); await ended(); await waitText("#stream-log", "18446744073709551615"); assert.equal(await page.locator("#invocation img").count(), 0);
    await select("failure"); await start(); await read(1); await channel("output").getByRole("button", { name: "Read next" }).click(); await waitText("#stream-channels", "producer failed"); await ended(); assert.equal(await page.locator("#invocation img").count(), 0);
    await select("input"); await start('[{"input":{"some":{"stream":"1"}},"label":"fail"}]');
    await channel("input").locator("input").fill("λ".repeat(200)); await channel("input").getByRole("button", { name: "Fail input" }).click(); await waitText("#stream-channels", "invalid stream failure text");
    await channel("input").locator("input").fill("caller failed"); await channel("input").getByRole("button", { name: "Fail input" }).click(); await waitText("#invoke-status", "Framework failure");
    await select("stalled-input"); await start('[{"stream":"1"}]'); for (let i = 0; i < 8; i++) await send(`"${i}"`);
    await channel("input").getByRole("button", { name: "Send item", exact: true }).click(); await waitText("#stream-channels", "Waiting for peer/credit"); assert.equal(await page.locator("#invoke-cancel").isEnabled(), true); await page.locator("#invoke-cancel").click(); await waitText("#invoke-status", "local_cancelled");
    await select("many"); await start();
    for (let i = 0; i < 105; i++) { await channel("output").getByRole("button", { name: "Read next" }).click(); await page.waitForFunction(text => document.querySelector("#stream-log > pre:last-child")?.textContent === text, `Output 1\n"${i}"`); }
    assert.equal(await page.locator("#stream-log > pre").count(), 100); await waitText("#stream-count", "5 older entries"); await page.locator("#invoke-cancel").click(); await waitText("#invoke-status", "local_cancelled");
    await select("oversized"); await start(); await channel("output").getByRole("button", { name: "Read next" }).click(); await waitText("#stream-status", "Item received but display failed"); await waitText("#invoke-status", "local_cancelled");
    await select("oversized-result"); await page.locator("#invoke-call").click(); await waitText("#invoke-status", "result display failed"); assert.equal(await page.locator("#invoke-status").getAttribute("data-kind"), "display"); await waitText("#stream-status", "Stream scope ended");
    await select("verdict"); await page.locator("#invoke-arguments").fill("[false]"); await page.locator("#invoke-call").click(); await waitText("#invoke-status", "Application result: error arm"); await ended(); assert.equal(await page.locator("#invoke-status").getAttribute("data-kind"), "domain");
    await start("[true]"); await read(1); await eof(); await ended(); await waitText("#invoke-status", "Application result: ok arm");
    await select("output", "device"); await page.locator("#invoke-entity").fill("1"); await start(); await waitUntil(() => calls.some(c => c.entity === 1n)); await page.locator("#invoke-cancel").click(); await waitText("#invoke-status", "local_cancelled");
    await select("output", "absent"); await page.locator("#invoke-call").click(); await waitText("#invoke-status", "Framework failure");
    await select("idle"); await page.locator("#invoke-deadline").fill("100"); await page.locator("#invoke-call").click(); await waitText("#invoke-status", "deadline_exceeded"); await page.locator("#invoke-deadline").fill("30000");
    await select("output"); await start(); await waitUntil(() => progress.get(1n) === 8); await world.lifecycle(LifecycleAction.Pause); await read(1); await waitUntil(() => progress.get(1n) === 9); await world.lifecycle(LifecycleAction.Stop); await waitText("#invoke-status", "Stream invocation ended");
    await world.lifecycle(LifecycleAction.Start); await ready(world);
    // Cancel a pending read and fence all stream controls/results on selection, world and reconnect.
    await select("idle"); await start(); await channel("output").getByRole("button", { name: "Read next" }).click(); await waitText("#stream-channels", "Waiting for peer"); await page.locator("#invoke-method").selectOption("progress"); assert.equal(await page.locator("#invoke-streams").isVisible(), false);
    await select("output"); await start(); await page.locator("#world").selectOption("2"); await select("output"); await start(); await waitText("#invoke-status", "Method returned"); assert.equal(await page.locator("#stream-log > pre").count(), 0); await read(1); assert.equal(await page.locator("#stream-log > pre").count(), 1);
    await page.screenshot({ path: fileURLToPath(new URL("../artifacts/streams.png", import.meta.url)), fullPage: true }); await page.setViewportSize({ width: 360, height: 800 }); assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true); await page.screenshot({ path: fileURLToPath(new URL("../artifacts/streams-mobile.png", import.meta.url)), fullPage: true });
    await page.locator("#disconnect").click(); const beforeReconnect = calls.length; await connect("inspector-browser-invoke-credential-0001", false, false, false, true); await select("output"); assert.equal(await page.locator("#invoke-streams").isVisible(), false); assert.equal(calls.length, beforeReconnect);
    await page.locator("#disconnect").click(); await connect("inspector-browser-invoke-credential-0001", true); await select("output"); assert.equal(await page.locator("#invoke-call").isEnabled(), false);
    assert.deepEqual(failures, []); console.log("Streams: reflected input/output/duplex/nested handles, manual pulls/backpressure, lossless items, EOF/failure, permissions, deadlines/cancel and stale contexts passed.");
  } catch (error) { console.error("Stream UI:", await page.locator("#invoke-status").textContent(), await page.locator("#stream-status").textContent(), await page.locator("#stream-channels").textContent(), failures); throw error; }
  finally { for (const owner of owners) await owner.unregister(); await world.lifecycle(LifecycleAction.Stop); await other.lifecycle(LifecycleAction.Stop); await Promise.all(tasks); }
}
