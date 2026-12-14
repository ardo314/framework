import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArguments, startInspector } from "../server.mjs";

async function fixture(t) {
  const parent = fileURLToPath(new URL("../artifacts/", import.meta.url));
  await mkdir(parent, { recursive: true });
  const directory = await mkdtemp(path.join(parent, "host-"));
  t.after(async () => {
    const resolved = await realpath(directory), root = await realpath(parent);
    assert.equal(path.dirname(resolved), root);
    await rm(resolved, { recursive: true });
  });
  for (const name of ["public", "dist", "sdk"]) await mkdir(path.join(directory, name));
  for (const [name, text] of [["public/index.html", "<h1>Inspector</h1>"], ["public/styles.css", "body{}"], ["dist/main.js", "export const app = true;"], ["sdk/index.js", "export const sdk = true;"], ["sdk/node.js", "private"], ["sdk/private.txt", "private"]]) await writeFile(path.join(directory, name), text);
  return { directory, options: { assetsRoot: directory, sdkRoot: path.join(directory, "sdk"), port: 0 } };
}

test("Node host serves only startup assets, with browser headers and HEAD support", async t => {
  const { directory, options } = await fixture(t);
  const server = await startInspector(options);
  t.after(() => new Promise(resolve => { server.close(resolve); server.closeAllConnections(); }));
  const origin = `http://127.0.0.1:${server.address().port}`;
  for (const [route, type] of [["/", "text/html"], ["/styles.css", "text/css"], ["/app/main.js", "text/javascript"], ["/sdk/index.js", "text/javascript"]]) {
    const response = await fetch(origin + route);
    assert.equal(response.status, 200); assert.ok(response.headers.get("content-type").startsWith(type));
    assert.equal(response.headers.get("cache-control"), "no-store");
    assert.equal(response.headers.get("x-content-type-options"), "nosniff");
    assert.equal(response.headers.get("referrer-policy"), "no-referrer");
  }
  for (const route of ["/sdk/node.js", "/sdk/private.txt", "/server.mjs", "/app/main.ts", "/sdk/index.js/extra", "/%2e%2e/server.mjs", "/missing"]) assert.equal((await fetch(origin + route)).status, 404);
  const head = await fetch(origin, { method: "HEAD" });
  assert.equal(head.status, 200); assert.equal(await head.text(), "");
  assert.equal(Number(head.headers.get("content-length")), (await readFile(path.join(directory, "public/index.html"))).length);
  const post = await fetch(origin, { method: "POST" }); assert.equal(post.status, 405); assert.equal(post.headers.get("allow"), "GET, HEAD");
  await writeFile(path.join(directory, "public/index.html"), "changed");
  assert.equal(await (await fetch(origin + "/?version=1")).text(), "<h1>Inspector</h1>");
});

test("missing builds and oversized assets fail before opening a listener", async t => {
  const { directory, options } = await fixture(t);
  await rm(path.join(directory, "sdk/index.js"));
  await assert.rejects(startInspector(options), /Build the TypeScript SDK/);
  await writeFile(path.join(directory, "sdk/index.js"), "export {};");
  await writeFile(path.join(directory, "dist/huge.js"), Buffer.alloc(4 * 1024 * 1024 + 1));
  await assert.rejects(startInspector(options), /Asset size limit/);
});

test("CLI supports explicit asset roots and IPv4/IPv6 addresses, rejecting bad options", () => {
  assert.deepEqual(parseArguments(["--listen", "127.0.0.1:0"]), { host: "127.0.0.1", port: 0 });
  assert.deepEqual(parseArguments(["--listen", "[::1]:8080"]), { host: "::1", port: 8080 });
  assert.deepEqual(parseArguments(["--assets", ".", "--sdk", "./sdk"]), { assetsRoot: path.resolve("."), sdkRoot: path.resolve("./sdk") });
  assert.deepEqual(parseArguments(["--help"]), { help: true });
  for (const args of [["--unknown"], ["--assets"], ["--sdk", "--listen"], ["--listen", "localhost:8080"], ["--listen", "127.0.0.1:65536"], ["--listen", "127.0.0.1:-1"]]) assert.throws(() => parseArguments(args));
});
