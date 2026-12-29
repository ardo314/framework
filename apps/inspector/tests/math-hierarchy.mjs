// Invoked by the math plugin acceptance runner against an isolated runtime.
import assert from "node:assert/strict";
import { chromium } from "playwright";
import { openWindow } from "./menus.mjs";

const prefix = "examples:math@1.0.0/";
const browser = await chromium.launch({ headless: true, ...(process.env.FRAMEWORK_BROWSER_CHANNEL ? { channel: process.env.FRAMEWORK_BROWSER_CHANNEL } : {}) });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 1000 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  const waitText = (selector, text) => page.waitForFunction(([selector, text]) => document.querySelector(selector)?.textContent.includes(text), [selector, text]);
  await page.goto(process.env.MATH_INSPECTOR_ORIGIN);
  await page.locator("#endpoint").fill(process.env.FRAMEWORK_URL);
  await page.locator("#credential").fill(process.env.MATH_BROWSER_CREDENTIAL);
  await page.locator("#connect").click();
  await waitText("#message", "Connected. Choose");
  await openWindow(page, "entities");
  await openWindow(page, "entity-inspector");

  async function create(translation, rotation, scale) {
    await page.locator("#entity-create").click();
    await waitText("#message", "Created entity");
    const id = (await page.locator("#entity-title").textContent()).match(/^Entity (\d+)$/)[1];
    await page.locator("#component").selectOption(prefix + "transformation3d");
    await waitText("#presence", "Component absent");
    await page.locator("#editor").fill(JSON.stringify({ translation, rotation, scale }));
    await page.locator("#save").click();
    await waitText("#message", "Component saved.");
    await waitText("#attached-components", "transformation3d");
    return id;
  }
  const xyz = (x, y, z) => ({ x, y, z });
  const root = await create(xyz(10, 0, 0), xyz(0, 0, Math.PI / 2), xyz(2, 1, 1));
  const child = await create(xyz(1, 0, 0), xyz(0, 0, Math.PI / 2), xyz(1, 1, 1));
  const leaf = await create(xyz(0, 2, 0), xyz(0, 0, 0), xyz(1, 1, 1));
  await page.locator('#field-editor [data-field="translation"]').fill(JSON.stringify(xyz(0, 3, 0)));
  await page.locator("#save").click();
  await waitText("#message", "Component saved.");
  await page.locator("#behaviour-picker summary").click();
  await page.locator("#add-behaviour-type").selectOption(prefix + "transform3d");
  await page.locator("#add-behaviour").click();
  await waitText("#attached-behaviours", "transform3d");

  await openWindow(page, "relationships");
  async function parent(source, target) {
    await page.locator("#relationship-type").selectOption(prefix + "transform-parent");
    await page.locator("#relationship-anchor").fill(source);
    await page.locator("#relationship-direction").selectOption("outgoing");
    await page.locator("#relationship-browse").click();
    await page.waitForFunction(source => {
      const state = document.querySelector("#relationship-list").dataset;
      return state.state === "live" && state.anchor === source;
    }, source);
    await page.locator("#relationship-neighbour").fill(target);
    await page.locator("#relationship-add").click();
    await waitText("#relationship-status", "Relationship added.");
    await page.locator(`#relationship-list [data-source="${source}"][data-target="${target}"]`).waitFor();
  }
  await parent(child, root);
  await parent(leaf, child);
  assert.deepEqual(errors, []);
  console.log(JSON.stringify([root, child, leaf]));
} finally {
  await browser.close();
}
