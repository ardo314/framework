import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createServer } from "node:http";
import { mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { fileURLToPath, pathToFileURL } from "node:url";
import path from "node:path";
import { chromium } from "playwright";
import { run } from "./shared.mjs";

const sdkRoot = fileURLToPath(new URL("../", import.meta.url));
const root = path.resolve(sdkRoot, "../..");
const npmCli = process.env.npm_execpath;
assert(npmCli, "run through npm test so npm's exact CLI path is available");
const npm = (args, cwd) => execFileSync(process.execPath, [npmCli, ...args], { cwd, encoding: "utf8", maxBuffer: 8 * 1024 * 1024 });
const tempRoot = path.resolve(tmpdir());
const directory = await mkdtemp(path.join(tempRoot, "framework-typescript-"));
let server, browser;
try {
  // Fresh compiler output, rather than a hand-authored lookalike or embedded application schemas.
  const inputs = ["conformance/encoding/values.framework", "conformance/schemas/linked/types.framework",
    "conformance/schemas/linked/api.framework", "conformance/schemas/linked/device.framework"];
  const bundle = JSON.parse(execFileSync("cargo", ["run", "--quiet", "-p", "framework-schema", "--", "link", ...inputs],
    { cwd: root, encoding: "utf8", maxBuffer: 8 * 1024 * 1024 }));
  const fixtures = JSON.parse(await readFile(path.join(root, "conformance/encoding/vectors.json"), "utf8"));
  const packed = JSON.parse(npm(["pack", "--json", "--pack-destination", directory], sdkRoot));
  await writeFile(path.join(directory, "package.json"), JSON.stringify({ type: "module", private: true }));
  npm(["install", "--ignore-scripts", "--no-audit", "--no-fund", "--offline", path.join(directory, packed[0].filename)], directory);
  await writeFile(path.join(directory, "consumer.ts"), await readFile(new URL("consumer.ts", import.meta.url)));
  await writeFile(path.join(directory, "tsconfig.json"), JSON.stringify({ compilerOptions: {
    target: "ES2022", module: "NodeNext", moduleResolution: "NodeNext", strict: true,
    lib: ["ES2022", "DOM"], types: [], noEmit: true,
  }, files: ["consumer.ts"] }));
  execFileSync(process.execPath, [path.join(sdkRoot, "node_modules/typescript/bin/tsc"), "-p", path.join(directory, "tsconfig.json")],
    { cwd: directory, stdio: "inherit" });
  await writeFile(path.join(directory, "entry.mjs"), 'export * from "@framework/world-sdk";\n');
  const sdk = await import(pathToFileURL(path.join(directory, "entry.mjs")).href);
  const result = await run(sdk, bundle, fixtures);
  // Node Buffer subclasses must not defeat the browser-neutral byte-copy contract.
  const key = Buffer.from([0, 255]), blob = new sdk.Blob(new sdk.Scope(1n), key); key[0] = 9;
  assert.deepEqual([...blob.key], [0, 255]);
  const rows = bundle.packages.map(p => [p.schema.package, p.fingerprint, Buffer.from(JSON.stringify(p.schema, (_, value) =>
    value && typeof value === "object" && !Array.isArray(value) ? Object.fromEntries(Object.entries(value).sort()) : value))]);
  const snapshot = sdk.Schemas.fromRows(rows); for (const row of rows) row[2].fill(0);
  assert.equal((await snapshot).component("t:e@1.0.0/ordered").length, 2);
  const byteInput = Buffer.from([0x42, 0x00, 0xff]), codec = new sdk.ValueCodec(await sdk.Schemas.fromBundle(bundle), new sdk.Scope(1n));
  const byteValue = codec.decode({ kind: "list", value: { kind: "primitive", value: "u8" } }, byteInput);
  byteInput[1] = 9; assert.deepEqual([...byteValue], [0, 255]);
  console.log(`Node installed package: ${result.vectors} shared vectors; ${result.checks} assertions`);

  const dist = path.join(directory, "node_modules/@framework/world-sdk/dist"), routes = new Map();
  for (const name of await readdir(dist)) if (name.endsWith(".js")) routes.set("/sdk/" + name, ["text/javascript", await readFile(path.join(dist, name))]);
  routes.set("/shared.mjs", ["text/javascript", await readFile(new URL("shared.mjs", import.meta.url))]);
  routes.set("/bundle.json", ["application/json", JSON.stringify(bundle)]);
  routes.set("/vectors.json", ["application/json", JSON.stringify(fixtures)]);
  server = createServer((request, response) => {
    const [mime, data] = routes.get(request.url) ?? ["text/html", "<!doctype html><title>Framework SDK acceptance</title>"];
    response.writeHead(200, { "content-type": mime }); response.end(data);
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  browser = await chromium.launch({ headless: true, ...(process.env.FRAMEWORK_BROWSER_CHANNEL ? { channel: process.env.FRAMEWORK_BROWSER_CHANNEL } : {}) });
  const page = await browser.newPage(), errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  const browserResult = await page.evaluate(async () => {
    const sdk = await import("/sdk/index.js"), { run } = await import("/shared.mjs");
    return await run(sdk, await (await fetch("/bundle.json")).json(), await (await fetch("/vectors.json")).json());
  });
  assert.deepEqual(browserResult, result); assert.deepEqual(errors, []);
  console.log(`Browser (${browser.version()}): ${browserResult.vectors} shared vectors; ${browserResult.checks} assertions`);
} finally {
  if (browser) await browser.close();
  if (server) await new Promise(resolve => server.close(resolve));
  assert.equal(path.dirname(path.resolve(directory)), tempRoot, "cleanup must stay below the test temporary root");
  assert(path.basename(directory).startsWith("framework-typescript-"));
  await rm(directory, { recursive: true, force: true });
}
