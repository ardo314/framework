import { createServer } from "node:http";
import { isIP } from "node:net";
import { readFile, readdir, stat } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const appDirectory = fileURLToPath(new URL("./", import.meta.url));
const maxFileBytes = 4 * 1024 * 1024;
const maxTotalBytes = 8 * 1024 * 1024;

// Only these startup-loaded assets are accessible over HTTP. The server has no
// runtime credentials or world state; browser clients use the public SDK directly.
async function loadAssets(assetsRoot, sdkRoot) {
  const assets = new Map();
  let total = 0;
  async function add(route, filename, contentType) {
    if ((await stat(filename)).size > maxFileBytes) throw new Error("Asset size limit exceeded");
    const data = await readFile(filename);
    if (assets.size >= 128 || data.length > maxFileBytes || total + data.length > maxTotalBytes) {
      throw new Error("Asset limits exceeded");
    }
    total += data.length;
    assets.set(route, { data, contentType });
  }
  async function modules(directory, prefix) {
    for (const entry of await readdir(directory, { withFileTypes: true })) {
      if ((!entry.isFile() && !entry.isSymbolicLink()) || !/^[a-z0-9-]+\.js$/.test(entry.name) || ["node.js", "nats-client-node.js"].includes(entry.name)) continue;
      await add(`${prefix}/${entry.name}`, path.join(directory, entry.name), "text/javascript; charset=utf-8");
    }
  }
  await add("/", path.join(assetsRoot, "public/index.html"), "text/html; charset=utf-8");
  await add("/styles.css", path.join(assetsRoot, "public/styles.css"), "text/css; charset=utf-8");
  await modules(path.join(assetsRoot, "dist"), "/app");
  await modules(sdkRoot, "/sdk");
  if (!assets.has("/app/main.js") || !assets.has("/sdk/index.js")) {
    throw new Error("Build the TypeScript SDK and inspector before starting");
  }
  return assets;
}

export async function startInspector({
  assetsRoot = appDirectory,
  sdkRoot = path.join(appDirectory, "node_modules/@framework/world-sdk/dist"),
  host = "127.0.0.1",
  port = 8080,
} = {}) {
  const assets = await loadAssets(assetsRoot, sdkRoot);
  const server = createServer((request, response) => {
    response.setHeader("cache-control", "no-store");
    response.setHeader("x-content-type-options", "nosniff");
    response.setHeader("referrer-policy", "no-referrer");
    if (request.method !== "GET" && request.method !== "HEAD") {
      response.writeHead(405, { allow: "GET, HEAD" }).end();
      return;
    }
    const asset = assets.get(request.url?.split("?", 1)[0]);
    if (!asset) { response.writeHead(404).end(); return; }
    response.writeHead(200, { "content-type": asset.contentType, "content-length": asset.data.length });
    response.end(request.method === "HEAD" ? undefined : asset.data);
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, host, () => { server.off("error", reject); resolve(); });
  });
  return server;
}

export function parseArguments(args) {
  const options = {};
  for (let index = 0; index < args.length; index++) {
    const flag = args[index];
    if (flag === "--help") return { help: true };
    if (!["--assets", "--sdk", "--listen"].includes(flag)) throw new Error("Unknown argument; use --help");
    const value = args[++index];
    if (!value || value.startsWith("--")) throw new Error(`${flag} requires a value`);
    if (flag === "--assets") options.assetsRoot = path.resolve(value);
    if (flag === "--sdk") options.sdkRoot = path.resolve(value);
    if (flag === "--listen") {
      const match = /^(?:\[([^\]]+)\]|([^:]+)):(\d+)$/.exec(value);
      const host = match?.[1] ?? match?.[2];
      const port = Number(match?.[3]);
      if (!host || !isIP(host) || !Number.isInteger(port) || port < 0 || port > 65535) throw new Error("--listen requires an IP:port address");
      options.host = host; options.port = port;
    }
  }
  return options;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    const options = parseArguments(process.argv.slice(2));
    if (options.help) console.log("node server.mjs [--listen 127.0.0.1:8080] [--assets INSPECTOR_DIRECTORY] [--sdk SDK_DIST]");
    else {
      const server = await startInspector(options);
      const address = server.address();
      console.log(`http://${isIP(address.address) === 6 ? `[${address.address}]` : address.address}:${address.port}`);
      for (const signal of ["SIGINT", "SIGTERM"]) process.once(signal, () => { server.close(); server.closeAllConnections(); });
    }
  } catch (error) { console.error(error.message); process.exitCode = 1; }
}
