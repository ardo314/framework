import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { createServer } from "node:http";
import { mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { fileURLToPath, pathToFileURL } from "node:url";
import path from "node:path";
import { chromium } from "playwright";
import { runConformance } from "./conformance.mjs";
import { fixtureOwner } from "./fixture-owner.mjs";
import { processOwner } from "./process-owner.mjs";
import { run } from "./shared.mjs";
import { runOnline, runBrowserRestrictions, NATIVE_TOKEN, BROWSER_TOKEN } from "./online.mjs";
import { runSessionEdges } from "./session.mjs";
import { runQueries } from "./queries.mjs";
import { runWorldState } from "./world-state.mjs";
import { runSchemaControl } from "./schema-control.mjs";
import { runComponentAdapters } from "./component-adapters.mjs";
import { runNativeExecution, startNodePlugin } from "./node-execution.mjs";
import { runInvocation } from "./execution.mjs";
import { runSubscriptionEdges } from "./subscriptions-peer.mjs";
import { runSubscriptions } from "./subscriptions.mjs";
import { runNativeSubscriptions } from "./node-subscriptions.mjs";
import { runEventEdges } from "./events-peer.mjs";
import { runEvents } from "./events.mjs";
import { startEventOwner } from "./node-events.mjs";
import { runCallValues } from "./call-values.mjs";
import { runStreams } from "./streams.mjs";
import { runStreamEdges } from "./streams-peer.mjs";
import { startStreamOwner, runNodeStreamExtra } from "./node-streams.mjs";
import { runGeneratedStreams } from "./generated-streams.mjs";
import { runBlobEdges } from "./blobs-peer.mjs";
import { runBlobs } from "./blobs.mjs";
import { runTransferEdges } from "./transfers-peer.mjs";
import { runTransfers, startTransferOwner } from "./transfers.mjs";
import { runCalleeEdges } from "./stream-callee-peer.mjs";
import { runPackageBindings, runPackagedZivid } from "./package-bindings.mjs";
import { configureNats } from "../../../tools/testing/nats.mjs";

const sdkRoot = fileURLToPath(new URL("../", import.meta.url));
const root = path.resolve(sdkRoot, "../..");
const npmCli = process.env.npm_execpath;
assert(npmCli, "run through npm test so npm's exact CLI path is available");
const npm = (args, cwd) => execFileSync(process.execPath, [npmCli, ...args], { cwd, encoding: "utf8", maxBuffer: 8 * 1024 * 1024 });
const tempRoot = path.resolve(tmpdir());
const directory = await mkdtemp(path.join(tempRoot, "framework-typescript-"));
let fixture, server, browser, host, broker, browserPlugin, eventOwner, streamOwner, transferOwner, acceptanceOwner, hostError = "";
try {
  if (!process.env.FRAMEWORK_SCHEMA_BIN) execFileSync("cargo", ["build", "--locked", "-p", "framework-schema", "--bin", "framework-schema"], { cwd: root, stdio: "inherit" });
  const compiler = process.env.FRAMEWORK_SCHEMA_BIN ?? path.join(root, "target/debug", process.platform === "win32" ? "framework-schema.exe" : "framework-schema");
  // Fresh compiler output, rather than a hand-authored lookalike or embedded application schemas.
  const inputs = ["sdks/typescript/tests/fixtures/encoding/values.framework", "sdks/typescript/tests/fixtures/linked/types.framework",
    "sdks/typescript/tests/fixtures/linked/api.framework", "sdks/typescript/tests/fixtures/linked/device.framework",
    "sdks/typescript/tests/fixtures/rust/values.framework", "sdks/typescript/tests/fixtures/typescript/names.framework",
    "sdks/typescript/tests/fixtures/typescript/world.framework", "sdks/typescript/tests/fixtures/typescript/execution.framework", "sdks/typescript/tests/fixtures/typescript/events.framework", "sdks/typescript/tests/fixtures/typescript/call-values.framework", "sdks/typescript/tests/fixtures/typescript/streams.framework", "sdks/typescript/tests/fixtures/typescript/stream-values.framework", "sdks/typescript/tests/fixtures/typescript/transfers.framework",
    "sdks/typescript/tests/fixtures/sdk.framework", "sdks/typescript/tests/fixtures/typescript/conformance.framework"];
  const extraSources = [
    "package foo-bar:baz@1.0.0; type count = u64;",
    "package foo:bar-baz@1.0.0; type count = u32;",
    "package test:typescript@2.0.0; component counter { value: u64 } behaviour worker implements demo:api/sensor@1.0.0; relationship parent;",
  ];
  for (const [i, source] of extraSources.entries()) {
    const input = path.join(directory, `extra-${i}.framework`); await writeFile(input, source); inputs.push(input);
  }
  const bundle = JSON.parse(execFileSync(compiler, ["link", ...inputs],
    { cwd: root, encoding: "utf8", maxBuffer: 8 * 1024 * 1024 }));
  const fixtures = JSON.parse(await readFile(path.join(root, "sdks/typescript/tests/fixtures/encoding/vectors.json"), "utf8"));
  const packed = JSON.parse(npm(["pack", "--json", "--pack-destination", directory], sdkRoot));
  await writeFile(path.join(directory, "package.json"), JSON.stringify({ type: "module", private: true }));
  npm(["install", "--ignore-scripts", "--no-audit", "--no-fund", "--offline", "--cache", path.join(directory, "npm-cache"), path.join(directory, packed[0].filename)], directory);
  const generate = (name, sources) => execFileSync(compiler, ["generate-typescript", ...sources,
    "--output", path.join(directory, name + ".ts")], { cwd: root, stdio: "inherit" });
  generate("generated", inputs);
  await writeFile(path.join(directory, "clone.ts"), await readFile(path.join(directory, "generated.ts")));
  const stale = path.join(directory, "stale.framework");
  await writeFile(stale, (await readFile(path.join(root, inputs[0]), "utf8")).replaceAll("z: u16", "z: u32"));
  generate("stale", [stale, ...inputs.slice(1)]);
  const staleSdk = path.join(directory, "stale-sdk.framework");
  await writeFile(staleSdk, (await readFile(path.join(root, "sdks/typescript/tests/fixtures/sdk.framework"), "utf8"))
    .replace("component counter { value: u64,", "component counter { value: u32,"));
  generate("stale-online", inputs.map(input => input === "sdks/typescript/tests/fixtures/sdk.framework" ? staleSdk : input));
  const metadata = path.join(directory, "metadata.framework"); await writeFile(metadata, "package empty:metadata@1.0.0; system processing; relationship parent;");
  generate("metadata", [metadata]);
  // Build and install exact distributions in dependency order. The SDK and
  // previously installed packages resolve from the consumer's node_modules.
  const packageNames = ["camera", "zivid", "units", "geometry", "spatial", "diamond"];
  const diamondSource = path.join(directory, "diamond.framework");
  await writeFile(diamondSource, "package examples:diamond@1.0.0; use examples:geometry@1.0.0{position3}; use examples:units@1.0.0{millimetres}; record measurement { position: position3, distance: millimetres }");
  const distributions = path.join(directory, "schema-distributions");
  for (const sources of [["examples/schemas/zivid"], ["examples/schemas/spatial"], [diamondSource, "examples/schemas/geometry"]]) {
    execFileSync(compiler, ["generate-typescript", ...sources, "--recursive-dir", distributions], { cwd: root, stdio: "inherit" });
  }
  for (const name of packageNames) {
    const packageDir = path.join(distributions, "ts", `examples_${name}`);
    execFileSync(process.execPath, [path.join(sdkRoot, "node_modules/typescript/bin/tsc"), "-p", path.join(packageDir, "tsconfig.json")],
      { cwd: packageDir, stdio: "inherit" });
    const [packedPackage] = JSON.parse(npm(["pack", "--ignore-scripts", "--json", "--pack-destination", directory], packageDir));
    npm(["install", "--ignore-scripts", "--no-audit", "--no-fund", "--offline", "--cache", path.join(directory, "npm-cache"), path.join(directory, packedPackage.filename)], directory);
  }
  await writeFile(path.join(directory, "installed-packages.mjs"), packageNames.map(name => `export * as ${name} from "@examples/${name}";`).join("\n"));
  await writeFile(path.join(directory, "consumer.ts"), await readFile(new URL("consumer.ts", import.meta.url)));
  await writeFile(path.join(directory, "generated-consumer.ts"), await readFile(new URL("generated-consumer.ts", import.meta.url)));
  await writeFile(path.join(directory, "native-consumer.ts"), await readFile(new URL("native-consumer.ts", import.meta.url)));
  execFileSync(compiler, ["scaffold-typescript", "examples/schemas/zivid", "--output", path.join(directory, "native-scaffold.ts")], { cwd: root, stdio: "inherit" });
  await writeFile(path.join(directory, "tsconfig.json"), JSON.stringify({ compilerOptions: {
    target: "ES2022", module: "NodeNext", moduleResolution: "NodeNext", strict: true,
    lib: ["ES2022", "DOM"], types: [], noUnusedLocals: true, noUnusedParameters: true,
    outDir: "compiled", declaration: true, noEmitOnError: true,
  }, files: ["consumer.ts", "generated-consumer.ts", "native-consumer.ts", "native-scaffold.ts", "generated.ts", "clone.ts", "stale.ts", "stale-online.ts", "metadata.ts"] }));
  execFileSync(process.execPath, [path.join(sdkRoot, "node_modules/typescript/bin/tsc"), "-p", path.join(directory, "tsconfig.json")],
    { cwd: directory, stdio: "inherit" });
  await writeFile(path.join(directory, "plugin-process.mjs"), await readFile(new URL("plugin-process.mjs", import.meta.url)));
  await writeFile(path.join(directory, "entry.mjs"), 'export * from "@framework/world-sdk";\n');
  const sdk = await import(pathToFileURL(path.join(directory, "entry.mjs")).href);
  const installedPackages = await import(pathToFileURL(path.join(directory, "installed-packages.mjs")).href);
  const packageResult = await runPackageBindings(sdk, installedPackages);
  console.log(`Node independent installed schema packages: ${packageResult.checks} assertions`);
  await writeFile(path.join(directory, "native.mjs"), 'export * from "@framework/world-sdk/node";\n');
  const native = await import(pathToFileURL(path.join(directory, "native.mjs")).href);
  const cbor = await import(pathToFileURL(path.join(directory, "node_modules/@framework/world-sdk/dist/cbor.js")).href);
  const generated = await import(pathToFileURL(path.join(directory, "compiled/generated.js")).href);
  const clone = await import(pathToFileURL(path.join(directory, "compiled/clone.js")).href);
  const staleBindings = await import(pathToFileURL(path.join(directory, "compiled/stale.js")).href);
  const staleOnline = await import(pathToFileURL(path.join(directory, "compiled/stale-online.js")).href);
  const sessionResult = await runSessionEdges(sdk, cbor, bundle, { generated, clone, stale: staleOnline, native });
  console.log(`Node session boundaries: ${sessionResult.checks} shared; ${sessionResult.nativeChecks} native assertions`);
  const subscriptionEdges = await runSubscriptionEdges(sdk, cbor, bundle, generated);
  console.log(`Node subscription boundaries: ${subscriptionEdges.checks} assertions`);
  const eventEdges = await runEventEdges(sdk, cbor, bundle, generated, clone, staleOnline, native);
  console.log(`Node event boundaries: ${eventEdges.checks} shared; ${eventEdges.nativeChecks} native assertions`);
  const callValues = await runCallValues(sdk, cbor, bundle, fixtures);
  console.log(`Node transient call values: ${callValues.checks} assertions`);
  const streamEdges = await runStreamEdges(sdk, cbor, bundle);
  console.log(`Node stream boundaries: ${streamEdges.checks} assertions`);
  const { Sha256 } = await import(pathToFileURL(path.join(directory, "node_modules/@framework/world-sdk/dist/sha256.js")).href);
  const blobEdges = await runBlobEdges(sdk, cbor, bundle, Sha256);
  console.log(`Node blob boundaries: ${blobEdges.checks} assertions`);
  const transferEdges = await runTransferEdges(sdk, cbor, bundle, native);
  console.log(`Node HTTP boundaries: ${transferEdges.checks} shared; ${transferEdges.nativeChecks} native assertions`);
  const calleeEdges = await runCalleeEdges(sdk, native, cbor, bundle);
  console.log(`Node stream callee boundaries: ${calleeEdges.checks} assertions`);
  const result = await run(sdk, bundle, fixtures);
  const { runGenerated } = await import("./generated.mjs");
  const generatedResult = runGenerated(sdk, generated, clone, staleBindings, fixtures);
  console.log(`Node generated bindings: ${generatedResult.checks} assertions`);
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
  const importMap = { "@framework/world-sdk": "/sdk/index.js" };
  for (const name of packageNames) {
    const packageDist = path.join(directory, `node_modules/@examples/${name}/dist`);
    importMap[`@examples/${name}`] = `/packages/${name}/index.js`;
    for (const file of await readdir(packageDist)) if (file.endsWith(".js")) routes.set(`/packages/${name}/${file}`, ["text/javascript", await readFile(path.join(packageDist, file))]);
  }
  routes.set("/installed-packages.mjs", ["text/javascript", await readFile(path.join(directory, "installed-packages.mjs"))]);
  routes.set("/package-bindings.mjs", ["text/javascript", await readFile(new URL("package-bindings.mjs", import.meta.url))]);
  for (const name of await readdir(dist)) if (name.endsWith(".js")) routes.set("/sdk/" + name, ["text/javascript", await readFile(path.join(dist, name))]);
  routes.set("/shared.mjs", ["text/javascript", await readFile(new URL("shared.mjs", import.meta.url))]);
  routes.set("/online.mjs", ["text/javascript", await readFile(new URL("online.mjs", import.meta.url))]);
  routes.set("/queries.mjs", ["text/javascript", await readFile(new URL("queries.mjs", import.meta.url))]);
  routes.set("/world-state.mjs", ["text/javascript", await readFile(new URL("world-state.mjs", import.meta.url))]);
  routes.set("/schema-control.mjs", ["text/javascript", await readFile(new URL("schema-control.mjs", import.meta.url))]);
  routes.set("/component-adapters.mjs", ["text/javascript", await readFile(new URL("component-adapters.mjs", import.meta.url))]);
  routes.set("/execution.mjs", ["text/javascript", await readFile(new URL("execution.mjs", import.meta.url))]);
  routes.set("/session.mjs", ["text/javascript", await readFile(new URL("session.mjs", import.meta.url))]);
  routes.set("/subscriptions-peer.mjs", ["text/javascript", await readFile(new URL("subscriptions-peer.mjs", import.meta.url))]);
  routes.set("/subscriptions.mjs", ["text/javascript", await readFile(new URL("subscriptions.mjs", import.meta.url))]);
  routes.set("/events-peer.mjs", ["text/javascript", await readFile(new URL("events-peer.mjs", import.meta.url))]);
  routes.set("/events.mjs", ["text/javascript", await readFile(new URL("events.mjs", import.meta.url))]);
  routes.set("/call-values.mjs", ["text/javascript", await readFile(new URL("call-values.mjs", import.meta.url))]);
  routes.set("/generated-streams.mjs", ["text/javascript", await readFile(new URL("generated-streams.mjs", import.meta.url))]);
  routes.set("/transfers-peer.mjs", ["text/javascript", await readFile(new URL("transfers-peer.mjs", import.meta.url))]);
  routes.set("/blobs-peer.mjs", ["text/javascript", await readFile(new URL("blobs-peer.mjs", import.meta.url))]);
  routes.set("/blob-fixture.mjs", ["text/javascript", await readFile(new URL("blob-fixture.mjs", import.meta.url))]);
  routes.set("/conformance.mjs", ["text/javascript", await readFile(new URL("conformance.mjs", import.meta.url))]);
  routes.set("/blobs.mjs", ["text/javascript", await readFile(new URL("blobs.mjs", import.meta.url))]);
  routes.set("/transfers.mjs", ["text/javascript", await readFile(new URL("transfers.mjs", import.meta.url))]);
  routes.set("/streams.mjs", ["text/javascript", await readFile(new URL("streams.mjs", import.meta.url))]);
  routes.set("/streams-peer.mjs", ["text/javascript", await readFile(new URL("streams-peer.mjs", import.meta.url))]);
  for (const name of ["generated", "clone", "stale", "stale-online"]) {
    // A native browser resolves the package import to the identical installed ESM core.
    routes.set(`/generated/${name}.js`, ["text/javascript", (await readFile(path.join(directory, "compiled", name + ".js"), "utf8")).replaceAll('"@framework/world-sdk"', '"/sdk/index.js"')]);
  }
  routes.set("/generated.mjs", ["text/javascript", await readFile(new URL("generated.mjs", import.meta.url))]);
  routes.set("/bundle.json", ["application/json", JSON.stringify(bundle)]);
  routes.set("/vectors.json", ["application/json", JSON.stringify(fixtures)]);
  server = createServer((request, response) => {
    const [mime, data] = routes.get(request.url) ?? ["text/html", `<!doctype html><title>Framework SDK acceptance</title><script type="importmap">${JSON.stringify({ imports: importMap })}</script>`];
    response.writeHead(200, { "content-type": mime }); response.end(data);
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;
  if (!process.env.FRAMEWORK_RUNTIME_BIN) execFileSync("cargo", ["build", "--locked", "-p", "framework-runtime", "--bin", "framework-runtime"], { cwd: root, stdio: "inherit" });
  const config = path.join(directory, "runtime.json");
  const runtimeSources = inputs.filter(input => typeof input === "string").map(input => path.resolve(root, input));
  runtimeSources.push(path.resolve(root, "examples/schemas/zivid"));
  const caps = ["read", "write", "install-schema", "execute", "lifecycle", "invoke"];
  await writeFile(config, JSON.stringify({ version: 1, listen: "127.0.0.1:0", data_dir: "data",
    network: { allowed_origins: [origin] }, worlds: [{ schemas: runtimeSources }, { schemas: runtimeSources }], credentials: [
      { token: NATIVE_TOKEN, kind: "native", worlds: [1, 2], capabilities: caps },
      { token: BROWSER_TOKEN, kind: "browser", worlds: [1, 2], capabilities: caps.filter(c => c !== "execute") },
      { token: "typescript-conformance-read-credential-00000001", kind: "native", worlds: [1], capabilities: ["read"] },
    ] }));
  const runtimeBinary = process.env.FRAMEWORK_RUNTIME_BIN ?? path.join(root, "target/debug", process.platform === "win32" ? "framework-runtime.exe" : "framework-runtime");
  broker = await configureNats(runtimeBinary, config);
  host = spawn(runtimeBinary,
    ["serve", "--config", config, "--shutdown-stdin"], { cwd: root, stdio: ["pipe", "pipe", "pipe"] });
  host.stderr.on("data", data => { hostError = (hostError + data).slice(-65536); });
  const lines = createInterface({ input: host.stdout });
  const runtimeUrl = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`runtime startup timed out: ${hostError}`)), 30000);
    lines.once("line", line => { clearTimeout(timer); resolve(line); });
    host.once("error", error => { clearTimeout(timer); reject(error); });
    host.once("exit", code => { clearTimeout(timer); reject(new Error(`runtime exited ${code}: ${hostError}`)); });
  });
  assert.match(runtimeUrl, /^(ws:\/\/127\.0\.0\.1:\d+\/v1\/ws|http:\/\/127\.0\.0\.1:\d+\/v2\/sessions)$/);
  {
    const { wsconnect } = await import("../dist/nats-client.js");
    const ticket = async caps => {
      const hello = cbor.encode([1n,0n,1n,[],0n,cbor.encode([NATIVE_TOKEN,[1n],["framework-value-cbor-v1"],new Uint8Array(caps)])]);
      const response = await fetch(runtimeUrl,{method:"POST",body:hello}); assert.equal(response.status,200); return await response.json();
    };
    const ordinary = await ticket([0]), connection = await wsconnect({servers:ordinary.browser_url,token:ordinary.token,reconnect:false});
    await connection.close();
    const nativeTicket = await ticket([0,3]);
    await assert.rejects(wsconnect({servers:nativeTicket.browser_url,token:nativeTicket.token,reconnect:false}));
    console.log("Broker native-only execution credential: accepted over native transport; rejected by WebSocket listener");
  }
  fixture = await fixtureOwner(sdk, native, runtimeUrl, NATIVE_TOKEN);
  const blobResult = await runBlobs(sdk, generated, runtimeUrl, NATIVE_TOKEN, 1n);
  console.log(`Node durable blobs: ${blobResult.checks} assertions; fixture content verified`);
  const onlineResult = await runOnline(sdk, runtimeUrl, NATIVE_TOKEN, 1n);
  console.log(`Node real-runtime sessions/state: ${onlineResult.checks} assertions`);
  const queryResult = await runQueries(sdk, runtimeUrl, NATIVE_TOKEN, 1n);
  console.log(`Node real-runtime queries/relationships: ${queryResult.checks} assertions`);
  const worldResult = await runWorldState(sdk, runtimeUrl, NATIVE_TOKEN, 1n);
  console.log(`Node real-runtime declarations/lifecycle/diagnostics: ${worldResult.checks} assertions`);
  const schemaResult = await runSchemaControl(sdk, runtimeUrl, NATIVE_TOKEN, 1n);
  const verifySources = async (name, result) => {
    const inputs = [];
    for (const [index, row] of result.sources.entries()) {
      const input = path.join(directory, `fetched-${name}-${index}.framework`); await writeFile(input, row.source); inputs.push(input);
    }
    const compiled = JSON.parse(execFileSync(compiler, ["link", ...inputs],
      { cwd: root, encoding: "utf8", maxBuffer: 8 * 1024 * 1024 }));
    assert.deepEqual(compiled.packages.map(p => [p.schema.package, p.fingerprint]).sort(), result.fingerprints);
  };
  await verifySources("node", schemaResult);
  console.log(`Node real-runtime schema control: ${schemaResult.checks} assertions; schema source/fingerprint roundtrip`);
  const adapterResult = await runComponentAdapters(sdk, generated, clone, staleOnline, runtimeUrl, NATIVE_TOKEN, 1n);
  console.log(`Node real-runtime generated component/projection adapters: ${adapterResult.checks} assertions`);
  const subscriptions = await runSubscriptions(sdk, generated, clone, staleOnline, runtimeUrl, NATIVE_TOKEN, 1n);
  console.log(`Node real-runtime subscriptions: ${subscriptions.checks} assertions`);
  const enableExecution = async handle => fixture.enable(handle);
  await enableExecution(1);
  acceptanceOwner = processOwner(directory, runtimeUrl, NATIVE_TOKEN, 1n);
  const acceptance = await runConformance(sdk, generated, runtimeUrl, NATIVE_TOKEN, 1n, acceptanceOwner.control);
  await acceptanceOwner.close(); acceptanceOwner = undefined;
  console.log(`Node combined SDK/process conformance: ${acceptance.checks} assertions`);
  const verifyTransfers = async handle => fixture.transfers(handle);
  transferOwner = await startTransferOwner(sdk, native, generated, runtimeUrl, NATIVE_TOKEN, 1n);
  const transferResult = await runTransfers(sdk, generated, runtimeUrl, NATIVE_TOKEN, 1n); await verifyTransfers(1);
  console.log(`Node HTTP transfers: ${transferResult.checks} assertions; fixture callers verified`);
  await transferOwner.close(); transferOwner = undefined;
  const executionResult = await runNativeExecution(sdk, native, generated, clone, staleOnline, runtimeUrl, NATIVE_TOKEN);
  console.log(`Node execution/invocation: ${executionResult.checks} assertions`);
  const nativeSubscriptions = await runNativeSubscriptions(sdk, native, runtimeUrl, NATIVE_TOKEN);
  console.log(`Node real-runtime registration/report observations: ${nativeSubscriptions.checks} assertions`);
  eventOwner = await startEventOwner(sdk, native, generated, runtimeUrl, NATIVE_TOKEN, 1n);
  const applicationEvents = await runEvents(sdk, generated, clone, staleOnline, runtimeUrl, NATIVE_TOKEN, 1n, eventOwner.control);
  console.log(`Node real-runtime application events: ${applicationEvents.checks} assertions`);
  await eventOwner.close(); eventOwner = undefined;
  const streamHostControl = async (action, handle) => fixture.streams(action, handle);
  const streamsResult = await runStreams(sdk, runtimeUrl, NATIVE_TOKEN, 1n, streamHostControl);
  console.log(`Node live stream callers: ${streamsResult.checks} assertions`);
  console.log("Node generated streams:", await runGeneratedStreams(sdk, generated, clone, runtimeUrl, NATIVE_TOKEN, 1n));
  streamOwner = await startStreamOwner(sdk, native, runtimeUrl, NATIVE_TOKEN, 1n, generated);
  console.log("Node generated Node streams:", await runGeneratedStreams(sdk, generated, clone, runtimeUrl, NATIVE_TOKEN, 1n, true));
  const nodeOwnedStreams = await runStreams(sdk, runtimeUrl, NATIVE_TOKEN, 1n, streamOwner.control, "test:typescript-streams@1.0.0/node-worker");
  const streamExtra = await runNodeStreamExtra(sdk, streamOwner, runtimeUrl, NATIVE_TOKEN, 1n, generated);
  await streamHostControl("stream-node-verify", "1");
  assert.deepEqual(streamOwner.failures, []);
  console.log(`Node stream implementations: ${nodeOwnedStreams.checks} caller; ${streamExtra.checks} nested/self/behaviour assertions; fixture caller verified`);
  await streamOwner.close(); streamOwner = undefined;
  const nativeCheck = await sdk.Client.connect(runtimeUrl, NATIVE_TOKEN, { capabilities: [0, 1, 3] });
  try { assert(nativeCheck.capabilities.includes(3), "an Origin-free native credential can negotiate Execute"); }
  finally { nativeCheck.close(); }
  const originFree = await runBrowserRestrictions(sdk, cbor, runtimeUrl, [BROWSER_TOKEN]);
  console.log(`Origin-free browser credential restrictions: ${originFree.checks} assertions`);
  browser = await chromium.launch({ headless: true, ...(process.env.FRAMEWORK_BROWSER_CHANNEL ? { channel: process.env.FRAMEWORK_BROWSER_CHANNEL } : {}) });
  const page = await browser.newPage(), errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.goto(origin);
  const browserPackages = await page.evaluate(async () => {
    const { runPackageBindings } = await import("/package-bindings.mjs");
    return await runPackageBindings(await import("/sdk/index.js"), await import("/installed-packages.mjs"));
  });
  assert.deepEqual(browserPackages, packageResult); assert.deepEqual(errors, []);
  console.log(`Browser independent installed schema packages: ${browserPackages.checks} assertions`);
  const browserSessions = await page.evaluate(async () => {
    const sdk = await import("/sdk/index.js"), cbor = await import("/sdk/cbor.js"), { runSessionEdges } = await import("/session.mjs");
    return await runSessionEdges(sdk, cbor, await (await fetch("/bundle.json")).json(), {
      generated: await import("/generated/generated.js"), clone: await import("/generated/clone.js"), stale: await import("/generated/stale-online.js"),
    });
  });
  assert.deepEqual(browserSessions, { checks: sessionResult.checks, nativeChecks: 0 }); assert.deepEqual(errors, []);
  console.log(`Browser session boundaries: ${browserSessions.checks} assertions`);
  const browserSubscriptionEdges = await page.evaluate(async () => {
    const { runSubscriptionEdges } = await import("/subscriptions-peer.mjs");
    return await runSubscriptionEdges(await import("/sdk/index.js"), await import("/sdk/cbor.js"),
      await (await fetch("/bundle.json")).json(), await import("/generated/generated.js"));
  });
  assert.deepEqual(browserSubscriptionEdges, subscriptionEdges); assert.deepEqual(errors, []);
  console.log(`Browser subscription boundaries: ${browserSubscriptionEdges.checks} assertions`);
  const browserEventEdges = await page.evaluate(async () => {
    const { runEventEdges } = await import("/events-peer.mjs");
    return await runEventEdges(await import("/sdk/index.js"), await import("/sdk/cbor.js"),
      await (await fetch("/bundle.json")).json(), await import("/generated/generated.js"),
      await import("/generated/clone.js"), await import("/generated/stale-online.js"));
  });
  assert.deepEqual(browserEventEdges, { checks: eventEdges.checks, nativeChecks: 0 }); assert.deepEqual(errors, []);
  console.log(`Browser event boundaries: ${browserEventEdges.checks} assertions`);
  const browserCallValues = await page.evaluate(async () => {
    const { runCallValues } = await import("/call-values.mjs");
    return await runCallValues(await import("/sdk/index.js"), await import("/sdk/cbor.js"),
      await (await fetch("/bundle.json")).json(), await (await fetch("/vectors.json")).json());
  });
  assert.deepEqual(browserCallValues, callValues); assert.deepEqual(errors, []);
  console.log(`Browser transient call values: ${browserCallValues.checks} assertions; fixed contract cases`);
  const browserTransferEdges = await page.evaluate(async () => {
    const { runTransferEdges } = await import("/transfers-peer.mjs");
    return await runTransferEdges(await import("/sdk/index.js"), await import("/sdk/cbor.js"), await (await fetch("/bundle.json")).json());
  });
  assert.deepEqual(browserTransferEdges, { checks: transferEdges.checks, nativeChecks: 0 }); assert.deepEqual(errors, []);
  console.log(`Browser HTTP boundaries: ${browserTransferEdges.checks} assertions`);
  const browserStreamEdges = await page.evaluate(async () => {
    const { runStreamEdges } = await import("/streams-peer.mjs");
    return await runStreamEdges(await import("/sdk/index.js"), await import("/sdk/cbor.js"), await (await fetch("/bundle.json")).json());
  });
  assert.deepEqual(browserStreamEdges, streamEdges); assert.deepEqual(errors, []);
  console.log(`Browser stream boundaries: ${browserStreamEdges.checks} assertions`);
  const browserBlobEdges = await page.evaluate(async () => {
    const { runBlobEdges } = await import("/blobs-peer.mjs"), { Sha256 } = await import("/sdk/sha256.js");
    return await runBlobEdges(await import("/sdk/index.js"), await import("/sdk/cbor.js"), await (await fetch("/bundle.json")).json(), Sha256);
  });
  assert.deepEqual(browserBlobEdges, blobEdges); assert.deepEqual(errors, []); console.log(`Browser blob boundaries: ${browserBlobEdges.checks} assertions`);
  const browserBlobs = await page.evaluate(async runtimeUrl => {
    const { runBlobs } = await import("/blobs.mjs");
    return await runBlobs(await import("/sdk/index.js"), await import("/generated/generated.js"), runtimeUrl,
      "typescript-conformance-browser-credential-00001", 2n);
  }, runtimeUrl);
  assert.deepEqual(browserBlobs, blobResult); assert.deepEqual(errors, []);
  console.log(`Browser durable blobs: ${browserBlobs.checks} assertions; fixture content verified`);
  const browserOnline = await page.evaluate(async runtimeUrl => {
    const sdk = await import("/sdk/index.js"), { runOnline, BROWSER_TOKEN, runBrowserRestrictions } = await import("/online.mjs");
    const online = await runOnline(sdk, runtimeUrl, BROWSER_TOKEN, 2n);
    const { runQueries } = await import("/queries.mjs");
    const queries = await runQueries(sdk, runtimeUrl, BROWSER_TOKEN, 2n);
    const { runWorldState } = await import("/world-state.mjs");
    const world = await runWorldState(sdk, runtimeUrl, BROWSER_TOKEN, 2n);
    const { runSchemaControl } = await import("/schema-control.mjs");
    const schemas = await runSchemaControl(sdk, runtimeUrl, BROWSER_TOKEN, 2n);
    const { runComponentAdapters } = await import("/component-adapters.mjs");
    const adapters = await runComponentAdapters(sdk, await import("/generated/generated.js"), await import("/generated/clone.js"),
      await import("/generated/stale-online.js"), runtimeUrl, BROWSER_TOKEN, 2n);
    const restrictions = await runBrowserRestrictions(sdk, await import("/sdk/cbor.js"), runtimeUrl);
    const { runSubscriptions } = await import("/subscriptions.mjs");
    const subscriptions = await runSubscriptions(sdk, await import("/generated/generated.js"), await import("/generated/clone.js"),
      await import("/generated/stale-online.js"), runtimeUrl, BROWSER_TOKEN, 2n);
    return { online, restrictions, queries, world, schemas, adapters, subscriptions };
  }, runtimeUrl);
  assert.deepEqual(browserOnline.online, onlineResult); assert.deepEqual(errors, []);
  assert.deepEqual(browserOnline.queries, queryResult);
  assert.deepEqual(browserOnline.world, worldResult);
  assert.deepEqual(browserOnline.schemas, schemaResult);
  assert.deepEqual(browserOnline.adapters, adapterResult);
  assert.deepEqual(browserOnline.subscriptions, subscriptions);
  console.log(`Browser real-runtime subscriptions: ${browserOnline.subscriptions.checks} assertions`);
  await enableExecution(2);
  acceptanceOwner = processOwner(directory, runtimeUrl, NATIVE_TOKEN, 2n);
  await page.exposeFunction("acceptanceControl", action => acceptanceOwner.control(action));
  const browserAcceptance = await page.evaluate(async runtimeUrl => {
    const { runConformance } = await import("/conformance.mjs");
    return await runConformance(await import("/sdk/index.js"), await import("/generated/generated.js"), runtimeUrl,
      "typescript-conformance-browser-credential-00001", 2n, globalThis.acceptanceControl);
  }, runtimeUrl);
  assert.deepEqual(browserAcceptance, acceptance); assert.deepEqual(errors, []);
  await acceptanceOwner.close(); acceptanceOwner = undefined;
  console.log(`Browser combined SDK/process conformance: ${browserAcceptance.checks} assertions`);
  transferOwner = await startTransferOwner(sdk, native, generated, runtimeUrl, NATIVE_TOKEN, 2n);
  const browserTransfers = await page.evaluate(async runtimeUrl => {
    const { runTransfers } = await import("/transfers.mjs");
    return await runTransfers(await import("/sdk/index.js"), await import("/generated/generated.js"), runtimeUrl,
      "typescript-conformance-browser-credential-00001", 2n);
  }, runtimeUrl);
  assert.deepEqual(browserTransfers, transferResult); await verifyTransfers(2); assert.deepEqual(errors, []);
  console.log(`Browser HTTP transfers: ${browserTransfers.checks} assertions; fixture callers verified`);
  await transferOwner.close(); transferOwner = undefined;
  eventOwner = await startEventOwner(sdk, native, generated, runtimeUrl, NATIVE_TOKEN, 2n);
  await page.exposeFunction("eventControl", (action, value) => eventOwner.control(action, value));
  const browserEvents = await page.evaluate(async runtimeUrl => {
    const { runEvents } = await import("/events.mjs");
    return await runEvents(await import("/sdk/index.js"), await import("/generated/generated.js"),
      await import("/generated/clone.js"), await import("/generated/stale-online.js"), runtimeUrl,
      "typescript-conformance-browser-credential-00001", 2n, globalThis.eventControl);
  }, runtimeUrl);
  assert.deepEqual(browserEvents, applicationEvents); assert.deepEqual(errors, []);
  console.log(`Browser real-runtime application events: ${browserEvents.checks} assertions`);
  await eventOwner.close(); eventOwner = undefined;
  await page.exposeFunction("streamHostControl", streamHostControl);
  const browserStreams = await page.evaluate(async runtimeUrl => {
    const { runStreams } = await import("/streams.mjs");
    return await runStreams(await import("/sdk/index.js"), runtimeUrl, "typescript-conformance-browser-credential-00001", 2n, globalThis.streamHostControl);
  }, runtimeUrl);
  assert.deepEqual(browserStreams, streamsResult); assert.deepEqual(errors, []);
  console.log(`Browser live stream callers: ${browserStreams.checks} assertions`);
  const browserGeneratedStreams = await page.evaluate(async runtimeUrl => {
    const { runGeneratedStreams } = await import("/generated-streams.mjs");
    return await runGeneratedStreams(await import("/sdk/index.js"), await import("/generated/generated.js"), await import("/generated/clone.js"), runtimeUrl,
      "typescript-conformance-browser-credential-00001", 2n);
  }, runtimeUrl);
  console.log("Browser generated streams:", browserGeneratedStreams);
  streamOwner = await startStreamOwner(sdk, native, runtimeUrl, NATIVE_TOKEN, 2n, generated);
  console.log("Node generated world 2 streams:", await runGeneratedStreams(sdk, generated, clone, runtimeUrl, NATIVE_TOKEN, 2n, true));
  const browserGeneratedNodeStreams = await page.evaluate(async runtimeUrl => {
    const { runGeneratedStreams } = await import("/generated-streams.mjs");
    return await runGeneratedStreams(await import("/sdk/index.js"), await import("/generated/generated.js"), await import("/generated/clone.js"), runtimeUrl,
      "typescript-conformance-browser-credential-00001", 2n, true);
  }, runtimeUrl);
  console.log("Browser generated Node streams:", browserGeneratedNodeStreams);
  await page.exposeFunction("nodeStreamControl", action => streamOwner.control(action));
  const browserNodeStreams = await page.evaluate(async runtimeUrl => {
    const { runStreams } = await import("/streams.mjs");
    return await runStreams(await import("/sdk/index.js"), runtimeUrl, "typescript-conformance-browser-credential-00001", 2n,
      globalThis.nodeStreamControl, "test:typescript-streams@1.0.0/node-worker");
  }, runtimeUrl);
  assert.deepEqual(browserNodeStreams, nodeOwnedStreams); assert.deepEqual(errors, []);
  await runNodeStreamExtra(sdk, streamOwner, runtimeUrl, NATIVE_TOKEN, 2n, generated);
  await streamHostControl("stream-node-verify", "2"); assert.deepEqual(streamOwner.failures, []);
  console.log(`Browser to Node stream implementations: ${browserNodeStreams.checks} assertions; fixture caller verified`);
  await streamOwner.close(); streamOwner = undefined;
  browserPlugin = await startNodePlugin(sdk, native, generated, runtimeUrl, NATIVE_TOKEN, 2n);
  const browserInvocation = await page.evaluate(async runtimeUrl => {
    const sdk = await import("/sdk/index.js"), generated = await import("/generated/generated.js"), { runInvocation } = await import("/execution.mjs");
    let nodeBlocked = false;
    try { await import("/sdk/node.js"); } catch { nodeBlocked = true; }
    if (!nodeBlocked || "register" in sdk) throw new Error("Node registration entry point must be unavailable to browsers");
    return await runInvocation(sdk, generated, runtimeUrl, "typescript-conformance-browser-credential-00001", 2n);
  }, runtimeUrl);
  // Node's native suite includes this identical caller suite plus execution-owner checks.
  assert.equal(browserInvocation.checks, (await runInvocation(sdk, generated, runtimeUrl, NATIVE_TOKEN, 2n)).checks);
  console.log(`Browser to Node/fixture invocation: ${browserInvocation.checks} assertions`);
  await browserPlugin.close(); browserPlugin = undefined;
  await runPackagedZivid(sdk, native, installedPackages.zivid, runtimeUrl, NATIVE_TOKEN, id => page.evaluate(async ({ url, token, id }) => {
    const sdk = await import("/sdk/index.js"), { zivid } = await import("/installed-packages.mjs");
    const client = await sdk.Client.connect(url, token, { capabilities: [0, 5] });
    try {
      const world = await client.world(2n), camera = new zivid.zivid_camera.Client(world, world.entity(BigInt(id)));
      return [[...await camera.getColor2d()], [...await camera.getZividFrame()]];
    } finally { client.close(); }
  }, { url: runtimeUrl, token: BROWSER_TOKEN, id: String(id) }), generated);
  console.log("Installed Zivid native implementation and browser caller: inherited and custom calls passed");
  console.log(`Browser real-runtime generated component/projection adapters: ${browserOnline.adapters.checks} assertions`);
  await verifySources("browser", browserOnline.schemas);
  console.log(`Browser real-runtime schema control: ${browserOnline.schemas.checks} assertions; schema source/fingerprint roundtrip`);
  console.log(`Browser real-runtime declarations/lifecycle/diagnostics: ${browserOnline.world.checks} assertions`);
  console.log(`Browser real-runtime queries/relationships: ${browserOnline.queries.checks} assertions`);
  console.log(`Browser real-runtime sessions/state: ${browserOnline.online.checks} assertions; ${browserOnline.restrictions.checks} raw/SDK restriction assertions`);
  await fixture.verify(); await fixture.close(); fixture = undefined;
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("runtime shutdown timed out")), 15000);
    host.once("exit", code => { clearTimeout(timer); if (code === 0) resolve(); else reject(new Error(`runtime shutdown ${code}: ${hostError}`)); });
    host.stdin.end("stop\n");
  });
  lines.close();
  const browserResult = await page.evaluate(async () => {
    const sdk = await import("/sdk/index.js"), { run } = await import("/shared.mjs");
    return await run(sdk, await (await fetch("/bundle.json")).json(), await (await fetch("/vectors.json")).json());
  });
  assert.deepEqual(browserResult, result); assert.deepEqual(errors, []);
  console.log(`Browser (${browser.version()}): ${browserResult.vectors} shared vectors; ${browserResult.checks} assertions`);
  const browserGenerated = await page.evaluate(async () => {
    const sdk = await import("/sdk/index.js"), { runGenerated } = await import("/generated.mjs");
    return runGenerated(sdk, await import("/generated/generated.js"), await import("/generated/clone.js"),
      await import("/generated/stale.js"), await (await fetch("/vectors.json")).json());
  });
  assert.deepEqual(browserGenerated, generatedResult); assert.deepEqual(errors, []);
  console.log(`Browser generated bindings: ${browserGenerated.checks} assertions`);
} catch (error) {
  if (streamOwner) console.error(`Node stream owner failures: ${streamOwner.failures.join("; ")}`);
  if (hostError) console.error(`runtime stderr: ${hostError}`);
  throw error;
} finally {
  if (fixture) await fixture.close();
  if (acceptanceOwner) await acceptanceOwner.close();
  if (transferOwner) await transferOwner.close();
  if (streamOwner) await streamOwner.close();
  if (eventOwner) await eventOwner.close();
  if (browserPlugin) await browserPlugin.close();
  if (host && host.exitCode === null && host.signalCode === null) {
    const exited = new Promise(resolve => host.once("exit", resolve));
    host.stdin.destroy(); host.kill(); await exited;
  }
  if (broker && broker.exitCode === null && broker.signalCode === null) {
    const exited = new Promise(resolve => broker.once("exit", resolve)); broker.kill(); await exited;
  }
  if (browser) await browser.close();
  if (server) await new Promise(resolve => server.close(resolve));
  assert.equal(path.dirname(path.resolve(directory)), tempRoot, "cleanup must stay below the test temporary root");
  assert(path.basename(directory).startsWith("framework-typescript-"));
  await rm(directory, { recursive: true, force: true });
}
