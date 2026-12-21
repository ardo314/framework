import { openWindow, instanceAction, selectWorld } from "./menus.mjs";
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { register, ready, publish } from "@framework/world-sdk/node";
import { Capability, Client, LifecycleAction, Named, Result, Some } from "@framework/world-sdk";

const longField = "field" + "x".repeat(507);
const source = `package test:inspector-events@1.0.0;
type count = u64;
record reading { count: count, owner: entity-ref, bytes: list<u8>, optional: option<option<u64>>, outcome: result<u64, string>, number: f64 }
record expanded-item { ${longField}: u8 }
interface base {
  changed: event<reading>;
  text: event<string>;
  expanded: event<list<expanded-item>>;
}
interface left implements base;
interface right implements base;
service worker implements left, right { direct: event<u64>; }
service absent implements base;
behaviour device implements base;
system ignored;`;

export async function runEvents({ page, world, other, url, connect, waitText }) {
  const base = "test:inspector-events@1.0.0/", owners = [], clients = [];
  const handler = async () => [];
  const select = async (target, event = "changed") => { await page.locator("#event-target").selectOption(base + target); await page.locator("#event-name").selectOption(event); };
  const watch = async () => { await page.locator("#event-subscribe").click(); await waitText("#event-status", "Watching live application events"); };
  const stop = async () => { await page.locator("#event-stop").click(); await waitText("#event-status", "Stopped."); };
  const rows = page.locator("#event-log > article"), payload = text => page.waitForFunction(text => document.querySelector("#event-log").textContent.includes(text), text);
  const event = (w, target = "worker", name = "text") => w.callable(base + target, target === "device" ? w.entity(1n) : undefined).event(name);
  try {
    await instanceAction(page, "disconnect");
    // Install after the browser has loaded: discovery needs neither a bundle rebuild nor generated bindings.
    for (const w of [world, other]) {
      await w.installSchemas([source]); await w.refreshSchemas(); await w.declareService(base + "worker"); await w.declareService(base + "absent"); await w.attachBehaviour(w.entity(1n), base + "device");
      owners.push(await register(w, base + "worker", handler), await register(w, base + "device", handler));
      await w.lifecycle(LifecycleAction.Start); await ready(w);
    }
    await connect("inspector-browser-read-credential-0000001", true);
    await page.setViewportSize({ width: 1280, height: 1100 }); await openWindow(page, "events");
    await select("device"); await page.locator("#event-entity").fill("99");
    await openWindow(page, "entities"); await page.getByRole("button", { name: "Entity 1", exact: true }).click();
    const behaviourRow = page.locator(`#attached-behaviours [data-type="${base}device"]`);
    await behaviourRow.click({ button: "right" });
    assert.equal(await behaviourRow.getByRole("button", { name: "Invoke Method", exact: true }).isEnabled(), false);
    await behaviourRow.getByRole("button", { name: "Subscribe to Event", exact: true }).click();
    assert.equal(await page.locator("#event-target").inputValue(), base + "device"); assert.equal(await page.locator("#event-entity").inputValue(), "1"); assert.equal(await page.locator("#event-stop").isEnabled(), false);
    await openWindow(page, "services");
    const serviceRow = page.locator("#service-list .catalog-row").filter({ hasText: base + "worker" });
    await serviceRow.click({ button: "right" }); await serviceRow.getByRole("button", { name: "Subscribe to Event", exact: true }).click();
    assert.equal(await page.locator("#event-target").inputValue(), base + "worker"); assert.equal(await page.locator("#event-entity").isEnabled(), false); assert.equal(await page.locator("#event-stop").isEnabled(), false);
    await select("worker"); assert.equal(await page.locator('#event-name option[value="changed"]').count(), 1); await waitText("#event-origin", base + "base");
    assert.equal(await page.locator("#event-entity").isEnabled(), false);
    assert.equal(await page.locator(`#event-target option[value="${base}base"]`).count(), 0);
    assert.equal(await page.locator(`#event-target option[value="${base}ignored"]`).count(), 0);
    await publish(event(world, "worker", "changed"), new Named(base + "reading", { count: new Named(base + "count", 7n), owner: world.entity(1n), bytes: new Uint8Array([0, 255]), optional: new Some(null), outcome: new Result(false, "old event"), number: NaN }));
    await watch(); assert.equal(await rows.count(), 0, "Subscriptions have no replay");
    const reading = { count: new Named(base + "count", 18446744073709551615n), owner: world.entity(1n), bytes: new Uint8Array([0, 255]), optional: new Some(new Some(0n)), outcome: new Result(false, "<img src=x onerror=alert(1)> application data"), number: -0 };
    for (let i = 0; i < 2; i++) { await publish(event(world, "worker", "changed"), new Named(base + "reading", reading)); await page.waitForFunction(n => document.querySelectorAll("#event-log > article").length === n, i + 1); }
    assert.deepEqual(await rows.evaluateAll(items => items.map(e => e.dataset.sequence)), ["1", "2"]);
    assert.deepEqual(JSON.parse(await rows.first().locator("pre").textContent()), { count: "18446744073709551615", owner: "1", bytes: "00ff", optional: { some: { some: "0" } }, outcome: { error: "<img src=x onerror=alert(1)> application data" }, number: "-0" });
    assert.equal(await page.locator("#events img").count(), 0); await waitText("#event-status", "Watching");
    const freshType = "test:inspector-events-new@1.0.0/fresh";
    await world.installSchemas(["package test:inspector-events-new@1.0.0; service fresh { tick: event<u64>; }"]); await world.refreshSchemas();
    await instanceAction(page, "refresh"); await waitText("#message", "Schema snapshot refreshed"); assert.equal(await rows.count(), 2, "Same-target refresh preserves the feed and log");
    assert.equal(await page.locator(`#event-target option[value="${freshType}"]`).count(), 1);
    await world.declareService(freshType); owners.push(await register(world, freshType, handler)); await ready(world);
    await publish(event(other, "worker", "changed"), new Named(base + "reading", { ...reading, owner: other.entity(1n) }));
    await publish(event(world, "worker", "changed"), new Named(base + "reading", reading)); await page.waitForFunction(() => document.querySelectorAll("#event-log > article").length === 3);
    await stop(); await publish(event(world, "worker", "changed"), new Named(base + "reading", reading)); await watch(); assert.equal(await rows.count(), 0);
    await publish(event(world, "worker", "changed"), new Named(base + "reading", reading)); await payload("18446744073709551615"); assert.equal(await rows.first().getAttribute("data-sequence"), "1");
    await page.locator("#event-target").selectOption(freshType); await watch(); await publish(world.callable(freshType).event("tick"), 73n); await payload('"73"');
    // An unavailable persistent instance can be observed and the same feed follows a later owner.
    await select("absent", "text"); await watch(); const replacement = await register(world, base + "absent", handler); owners.push(replacement); await ready(world);
    await publish(event(world, "absent"), "owner appeared"); await payload("owner appeared"); await replacement.unregister();
    const replacementClient = await Client.connect(url, "inspector-native-test-credential-00000001", { capabilities: [Capability.Read, Capability.Execute] }); clients.push(replacementClient);
    const replacementWorld = await replacementClient.world(1n), again = await register(replacementWorld, base + "absent", handler); owners.push(again);
    await ready(replacementWorld); await publish(event(replacementWorld, "absent"), "owner replaced"); await payload("owner replaced");
    await select("device", "text"); await page.locator("#event-entity").fill("18446744073709551616"); assert.equal(await page.locator("#event-subscribe").isEnabled(), false);
    await page.locator("#event-entity").fill("18446744073709551615"); await page.locator("#event-subscribe").click(); await waitText("#event-status", "Framework error"); assert.equal(await page.locator("#event-subscribe").isEnabled(), true);
    await page.locator("#event-entity").fill("1"); await watch(); await publish(event(world, "device"), "behaviour event"); await payload("behaviour event"); await waitText("#event-source", "entity 1");
    await page.locator("#event-entity").fill(""); assert.equal(await rows.count(), 0); assert.equal(await page.locator("#event-stop").isEnabled(), false);
    await page.locator("#event-name").focus(); const discovered = await world.createEntity();
    await page.waitForFunction(id => [...document.querySelector("#event-entities").options].some(o => o.value === id), String(discovered.id));
    assert.equal(await page.locator("#event-entity").inputValue(), "", "Late discovery preserves a cleared entity draft after blur"); await world.deleteEntity(discovered);
    // Hold a real handshake, change event, then drain/close it without closing the browser session.
    await select("worker", "text"); await page.evaluate(() => holdInspectorRequests()); await page.locator("#event-subscribe").click(); await page.waitForFunction(() => pendingInspectorRequests() > 0);
    await page.locator("#event-name").selectOption("direct"); await page.evaluate(() => releaseInspectorRequests()); await watch(); await publish(event(world, "worker", "direct"), 42n); await payload('"42"');
    // Repeated close/open exceeds the live subscription admission count if cleanup leaks.
    for (let i = 0; i < 18; i++) { await stop(); await watch(); }
    await select("worker", "text"); await watch();
    for (let i = 1; i <= 102; i++) { await publish(event(world), `entry ${i}`); await payload(`entry ${i}`); }
    assert.equal(await rows.count(), 100); assert.equal(await rows.first().getAttribute("data-sequence"), "3"); await waitText("#event-count", "2 older entries"); await waitText("#event-status", "Watching");
    await page.locator("#event-clear").click(); assert.equal(await rows.count(), 0);
    // Text budget evicts visible history independently of server delivery. One oversized display terminates explicitly.
    for (let i = 0; i < 18; i++) { await publish(event(world), `budget-${i}:` + "a".repeat(15000)); await payload(`budget-${i}:`); }
    assert.equal(await rows.count(), 17); await waitText("#event-count", "1 older entries");
    await page.locator("#event-name").selectOption("expanded"); await watch();
    await publish(event(world, "worker", "expanded"), [new Named(base + "expanded-item", { [longField]: 0 })]); await page.waitForFunction(() => document.querySelectorAll("#event-log > article").length === 1);
    // Tiny encoded records expand through long reflected field names, staying below the runtime's 16 KiB event cap.
    await publish(event(world, "worker", "expanded"), Array.from({ length: 600 }, () => new Named(base + "expanded-item", { [longField]: 0 })));
    await waitText("#event-status", "received but cannot be displayed"); assert.equal(await page.locator("#event-stop").isEnabled(), false); await waitText("#event-status", "Subscription stopped");
    assert.equal(await rows.count(), 1, "Display failure retains the preceding visible event");
    await page.locator("#event-name").selectOption("text");
    // Stall only consumption of a real SDK feed: overflow its bounded queue and surface the actual event_gap.
    await page.evaluate(async () => {
      const { EventSource } = await import("/sdk/index.js"), original = EventSource.prototype.subscribe;
      let release; const gate = new Promise(resolve => { release = resolve; });
      globalThis.restoreEventConsumer = () => { release(); EventSource.prototype.subscribe = original; };
      EventSource.prototype.subscribe = async function(...args) {
        const feed = await original.apply(this, args); globalThis.stalledEventFeed = feed;
        return { close: () => feed.close(), [Symbol.asyncIterator]() { return this; }, async next() { await gate; return feed.next(); }, return: () => feed.return() };
      };
    });
    await watch(); for (let i = 0; i < 12; i++) await publish(event(world), `gap ${i}`);
    await page.waitForFunction(() => stalledEventFeed.error?.code === "event_gap"); await page.evaluate(() => restoreEventConsumer());
    await waitText("#event-status", "Event gap:"); await waitText("#event-status", "cannot be recovered"); assert.equal(await rows.count(), 0);
    await watch(); await publish(event(world), "after explicit resubscribe"); await payload("after explicit resubscribe"); assert.equal(await rows.count(), 1);
    await page.screenshot({ path: fileURLToPath(new URL("../artifacts/events.png", import.meta.url)), fullPage: true });
    await page.setViewportSize({ width: 360, height: 800 }); assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    await page.screenshot({ path: fileURLToPath(new URL("../artifacts/events-mobile.png", import.meta.url)), fullPage: true });
    // A held opening cannot repaint after changing worlds or disconnecting.
    await stop(); await page.evaluate(() => holdInspectorRequests()); await page.locator("#event-subscribe").click(); await page.waitForFunction(() => pendingInspectorRequests() > 0);
    await selectWorld(page, "2"); await page.evaluate(() => releaseInspectorRequests()); await waitText("#message", "Connected. Choose"); assert.equal(await rows.count(), 0); assert.equal(await page.locator("#event-source").textContent(), "");
    await select("worker", "text"); await watch(); await publish(event(world), "old world"); await publish(event(other), "new world"); await payload("new world"); assert.equal(await rows.count(), 1); await waitText("#event-source", "World 2");
    await stop(); await page.evaluate(() => holdInspectorRequests()); await page.locator("#event-subscribe").click(); await page.waitForFunction(() => pendingInspectorRequests() > 0); await instanceAction(page, "disconnect"); await page.evaluate(() => releaseInspectorRequests());
    assert.equal(await rows.count(), 0); await connect("inspector-browser-read-credential-0000001", true); await select("worker", "text"); assert.equal(await rows.count(), 0); assert.equal(await page.locator("#event-stop").isEnabled(), false);
    await watch(); await publish(event(world), "fresh connection"); await payload("fresh connection");
    console.log("Events: dynamic/inherited reflection, read-only subscription, lossless payloads, unavailable/replaced owners, bounded display, real queue gaps, explicit recovery and stale-context isolation passed.");
  } catch (error) {
    console.error("Event assertion context:", await page.evaluate(() => ({ connection: document.querySelector("#status").textContent, message: document.querySelector("#message").textContent, world: document.querySelector("#world").value,
      target: document.querySelector("#event-target").value, event: document.querySelector("#event-name").value, entity: document.querySelector("#event-entity").value, source: document.querySelector("#event-source").textContent,
      status: document.querySelector("#event-status").textContent, count: document.querySelector("#event-count").textContent, sequences: [...document.querySelectorAll("#event-log > article")].map(e => e.dataset.sequence) })));
    throw error;
  } finally { for (const owner of owners) await owner.unregister(); for (const client of clients) client.close(); }
}
