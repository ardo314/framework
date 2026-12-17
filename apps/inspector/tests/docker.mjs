import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const project = `framework-docker-test-${process.pid}-${Date.now()}`;
const compose = (...args) => execFileSync("docker", ["compose", "-p", project, ...args], {
  cwd: root, encoding: "utf8", timeout: 180000, stdio: ["ignore", "pipe", "inherit"],
});
const configuration = () => compose("exec", "-T", "runtime", "cat", "/data/runtime.local.json");
const origin = "http://127.0.0.1:8080";
let browser;
try {
  compose("up", "-d", "--no-build", "--wait", "--wait-timeout", "120");
  const configText = configuration();
  const config = JSON.parse(configText);
  assert.equal(config.listen, "0.0.0.0:7760");
  assert.equal(config.worlds.length, 1);
  assert.equal(config.nats.url, "nats://nats:4222");
  assert.equal(config.nats.client_url, "nats://127.0.0.1:4222");
  assert.equal(config.nats.browser_url, "ws://127.0.0.1:9222");
  assert.equal(new Set(config.credentials.map(c => c.token)).size, 2);
  const credential = config.credentials.find(c => c.kind === "browser").token;
  const permissions = compose("exec", "-T", "runtime", "stat", "-c", "%a", "/data/runtime.local.json").trim();
  assert.equal(permissions, "600");
  assert.notEqual(compose("exec", "-T", "runtime", "id", "-u").trim(), "0");
  assert.notEqual(compose("exec", "-T", "inspector", "id", "-u").trim(), "0");
  assert.notEqual(compose("exec", "-T", "nats", "id", "-u").trim(), "0");
  compose("exec", "-T", "nats", "sh", "-c", "test ! -e /config/runtime.local.json && test ! -d /config/framework-data");
  assert.equal((await fetch("http://127.0.0.1:7760/health")).status, 200);
  assert.equal((await fetch("http://127.0.0.1:7760/v1/ws")).status, 404);
  for (const route of ["/", "/styles.css", "/app/main.js", "/sdk/index.js"]) {
    const response = await fetch(origin + route);
    assert.equal(response.status, 200);
    assert.ok(!(await response.text()).includes(credential), "Assets must not contain credentials");
  }
  for (const route of ["/runtime.local.json", "/sdk/node.js"]) {
    assert.equal((await fetch(origin + route)).status, 404);
  }
  browser = await chromium.launch({ headless: true, ...(process.env.FRAMEWORK_BROWSER_CHANNEL ? { channel: process.env.FRAMEWORK_BROWSER_CHANNEL } : {}) });
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  const connect = async () => {
    await page.goto(origin);
    await page.locator("#endpoint").fill("http://127.0.0.1:7760/v2/sessions");
    await page.locator("#credential").fill(credential);
    await page.locator("#connect").click();
    await page.waitForFunction(() => document.querySelector("#message").textContent.includes("Connected. Choose"));
    assert.equal(await page.locator("#credential").inputValue(), "");
  };
  await connect();
  assert.equal(await page.locator("#world option").count(), 1);
  await page.locator("#entity-create").click();
  await page.waitForFunction(() => document.querySelector("#message").textContent.includes("Created entity"));
  await page.getByRole("button", { name: "Entity 1", exact: true }).waitFor();
  await page.goto("about:blank");
  // down sends SIGTERM and removes containers, keeping only this project's volume.
  compose("down", "--timeout", "30");
  compose("up", "-d", "--no-build", "--wait", "--wait-timeout", "120");
  assert.ok(configuration() === configText, "Container recreation must preserve configuration");
  await connect();
  await page.getByRole("button", { name: "Entity 1", exact: true }).waitFor();
  await page.locator("#entity-create").click();
  await page.getByRole("button", { name: "Entity 2", exact: true }).waitFor();
  assert.deepEqual(errors, []);
  console.log("Docker acceptance passed: healthy NATS/runtime/inspector, isolated broker configuration, browser authentication/editing, persistent configuration and worlds.");
} finally {
  try { if (browser) await browser.close(); }
  finally { compose("down", "--volumes", "--timeout", "30"); }
}
