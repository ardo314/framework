// Installed SDK faults shared by Node and a real browser; no live content is published here.
import { admitBlobUpload } from "./blob-fixture.mjs";
export async function runBlobEdges(sdk, cbor, bundle, Sha256) {
  let checks = 0;
  const check = (v, message = "blob peer assertion failed") => { checks++; if (!v) throw Error(message); };
  const rejects = async (action, type) => { try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); return error; } throw Error(`expected ${type.name}`); };
  const settle = async predicate => { const end = performance.now() + 3000; while (!predicate()) {
    if (performance.now() > end) throw Error("blob peer did not settle"); await new Promise(resolve => setTimeout(resolve, 0));
  } };
  const hex = data => Array.from(data, b => b.toString(16).padStart(2, "0")).join("");
  const digest = async data => new Uint8Array(await crypto.subtle.digest("SHA-256", new Uint8Array(data).buffer));
  for (const size of [0,1,55,56,63,64,65,127,128,1000,65535,65536,65537,1048576]) {
    const data = Uint8Array.from({ length: size }, (_, i) => (i * 13 + 19) % 256), hash = new Sha256();
    let offset = 0; while (offset < size) { const end = Math.min(size, offset + (offset % 137) + 1); hash.update(data.subarray(offset, end)); offset = end; }
    check(hex(hash.finish()) === hex(await digest(data)), `incremental SHA-256 at ${size} bytes`);
  }
  const originalSocket = globalThis.WebSocket, originalFetch = globalThis.fetch, clients = [], requests = [], writes = [];
  const canonical = value => JSON.stringify(value, (_, v) => v && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort()) : v);
  const rows = bundle.packages.map(p => [p.schema.package, p.fingerprint, new TextEncoder().encode(canonical(p.schema))]);
  let latest, http, allocations = 0, content = Uint8Array.of(1,2,3,4);
  class Socket extends EventTarget {
    static OPEN = 1; readyState = 0; bufferedAmount = 0; frames = [];
    constructor() { super(); latest = this; allocations++; queueMicrotask(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }); }
    send(data) {
      const frame = cbor.decode(new Uint8Array(data)); this.frames.push(frame); const body = cbor.decode(frame[5]);
      const reply = frame[4] === 0n ? [new Uint8Array(24), body[3], [1n,2n], 1048576n, 32n, body[2].length === 2 ? "framework-value-cbor-v1+http-v1" : "framework-value-cbor-v1"]
        : frame[4] === 2n ? rows : 7n;
      const event = new Event("message"); Object.defineProperty(event, "data", { value: cbor.encode([1n,1n,frame[2],frame[3],frame[4],cbor.encode(reply)]).buffer }); this.dispatchEvent(event);
    }
    close() { this.readyState = 3; }
  }
  const response = async (url, options) => {
    const key = url.split("/")[6];
    if (options.method === "POST") return new Response(null, { status: 201 });
    if (options.method === "PUT") { writes.push(new Uint8Array(options.body)); return new Response(null, { status: 204 }); }
    if (options.method === "DELETE") return new Response(null, { status: 204 });
    if (!options.headers.range) return new Response(new Uint8Array(), { headers: { "content-length": "0", "x-framework-sha256": key } });
    const [start, end] = options.headers.range.slice(6).split("-").map(Number);
    if (start >= content.length) return new Response(null, { status: 416 });
    const bytes = content.slice(start, Math.min(end + 1, content.length));
    return new Response(bytes, { status: 206, headers: { "content-length": String(bytes.length), "x-framework-sha256": key,
      "content-range": `bytes ${start}-${start + bytes.length - 1}/${content.length}` } });
  };
  const stalled = options => new Promise((_, reject) => {
    if (options.signal.aborted) reject(new DOMException("aborted", "AbortError"));
    else options.signal.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")), { once: true });
  });
  const open = async (options = {}) => { const client = await sdk.Client.connect("ws://example.invalid/v1/ws?secret=discard", "private-blob-test-credential-00000000001", options); clients.push(client); return [client, await client.world(1n), latest]; };
  globalThis.WebSocket = Socket; globalThis.fetch = async (url, options) => { requests.push({ url, options }); return await http(url, options); };
  try {
    http = response;
    for (const maxBlobBytes of [-1n, 1n << 64n, 1, null]) await rejects(() => open({ maxBlobBytes }), sdk.ValueError);
    check(allocations === 0);
    // Reproduce checkpoint contention at upload admission, using the installed SDK.
    // The SDK exposes rejection once; fixture setup alone retries before producing bytes.
    {
      const [fixtureClient, fixtureWorld] = await open();
      let admissions = 0, chunks = 0, finishes = 0;
      http = async (url, options) => {
        if (options.method === "POST" && !url.endsWith("/finish")) {
          admissions++;
          if (admissions <= 2) return new Response(null, { status: 429 });
        }
        if (options.method === "PUT") chunks++;
        if (url.endsWith("/finish")) finishes++;
        return await response(url, options);
      };
      const rejected = await rejects(() => fixtureWorld.blobs.uploadBytes(content), sdk.HttpError);
      check(rejected.status === 429 && admissions === 1 && chunks === 0 && finishes === 0);
      await admitBlobUpload(sdk, options => fixtureWorld.blobs.uploadBytes(content, options));
      check(admissions === 3 && chunks === 1 && finishes === 1);
      for (const status of [0, 403, 409, 500, 503]) {
        let attempts = 0;
        const failure = new sdk.HttpError(status, "fixture failure");
        const error = await rejects(() => admitBlobUpload(sdk, async () => { attempts++; throw failure; }), sdk.HttpError);
        check(error === failure && attempts === 1);
      }
      let attempts = 0;
      const expired = await rejects(() => admitBlobUpload(sdk, async options => {
        if (!(options.timeoutMs > 0 && options.timeoutMs <= 25)) throw Error("fixture deadline was reset");
        attempts++; throw new sdk.HttpError(429, "busy");
      }, 25), sdk.HttpError);
      check(attempts > 0 && expired.status === 429 && expired.message.includes("HTTP 429"));
      fixtureClient.close(); writes.length = 0; requests.length = 0; http = response;
    }
    let [client, world, socket] = await open(); let blob = new sdk.Blob(world.scope, await digest(content));
    const actual = await world.blobs.readRange(blob, 0n, 4); check(hex(actual.data) === hex(content) && actual.total === 4n);
    let sourceClosed = false, produced = 0; const expectedDigest = await digest(content), mutable = expectedDigest.slice();
    async function* chunks() { try { produced++; yield content.slice(0,2); mutable.fill(0); produced++; yield content.slice(2); } finally { sourceClosed = true; } }
    const uploaded = await world.blobs.upload(chunks(), { length: 4n, sha256: mutable });
    check(sourceClosed && produced === 2 && hex(uploaded.key) === hex(expectedDigest)); check(writes.length === 2 && hex(writes[0]) === "0102" && hex(writes[1]) === "0304");
    for (const { url, options } of requests) {
      check(url.startsWith("http://example.invalid/v1/blobs/1/") && !url.includes("secret="));
      check(options.headers["x-framework-session"] === "00".repeat(24) && options.redirect === "error" && options.credentials === "omit");
    }
    for (const options of [{ length: 1, sha256: mutable }, { length: -1n, sha256: mutable }, { length: 4n, sha256: new Uint8Array(31) }])
      await rejects(() => world.blobs.upload(chunks(), options), sdk.ValueError);
    await rejects(() => world.blobs.upload([], { length: 0n, sha256: expectedDigest }), sdk.ValueError);
    for (const chunks of [async function*() { yield new Uint8Array(65537); }, async function*() { yield "wrong"; }, async function*() { yield Uint8Array.of(1,2); }, async function*() {}]) {
      const before = requests.filter(r => r.url.endsWith("/finish")).length;
      await rejects(() => world.blobs.upload(chunks(), { length: 1n, sha256: expectedDigest }), sdk.ValueError);
      check(requests.filter(r => r.url.endsWith("/finish")).length === before); await new Promise(resolve => setTimeout(resolve, 0));
    }
    const before = requests.length;
    await rejects(() => world.blobs.readRange(new sdk.Blob(new sdk.Scope(1n), expectedDigest), 0n), sdk.ValueError);
    await rejects(() => world.blobs.readRange(new sdk.Blob(world.scope, new Uint8Array(16)), 0n), sdk.ValueError);
    for (const [offset, length] of [[-1n,1], [1n << 64n,1], [(1n << 64n)-1n,2], [0n,65537], [0n,0], [0,1]])
      await rejects(() => world.blobs.readRange(blob, offset, length), sdk.ValueError);
    check(requests.length === before);
    client.close(); [client, world] = await open({ httpTransfers: false });
    await rejects(() => world.blobs.uploadBytes(new Uint8Array()), sdk.ValueError);
    await rejects(() => world.blobs.readRange(new sdk.Blob(world.scope, expectedDigest), 0n), sdk.ValueError); client.close();
    // Header/body faults never expose a partial range.
    for (const fault of ["digest", "format", "start", "end", "total", "length", "truncated", "overflow", "encoding", "status", "redirect"]) {
      [client, world] = await open(); blob = new sdk.Blob(world.scope, expectedDigest);
      http = async () => {
        let data = content.slice(), status = 206;
        const headers = { "content-length": "4", "x-framework-sha256": hex(expectedDigest), "content-range": "bytes 0-3/4" };
        if (fault === "digest") headers["x-framework-sha256"] = "0".repeat(64);
        if (fault === "format") headers["content-range"] = "bytes */4";
        if (fault === "start") headers["content-range"] = "bytes 1-3/4";
        if (fault === "end") headers["content-range"] = "bytes 0-2/4";
        if (fault === "total") headers["content-range"] = "bytes 0-3/18446744073709551616";
        if (fault === "length") headers["content-length"] = "5";
        if (fault === "truncated") data = data.slice(1);
        if (fault === "overflow") data = new Uint8Array(5);
        if (fault === "encoding") headers["content-encoding"] = "gzip";
        if (fault === "status") status = 404;
        if (fault === "redirect") { status = 307; headers.location = "https://untrusted.invalid/"; }
        return new Response(data, { status, headers });
      };
      const error = await rejects(() => world.blobs.readRange(blob, 0n, 4), ["status","redirect"].includes(fault) ? sdk.HttpError : sdk.ProtocolError);
      check(!error.message.includes("untrusted.invalid") && !client.closed); check((await world.createEntity()).id === 7n); client.close();
    }
    http = response; [client, world] = await open();
    // Full consumption detects corrupted bytes; partial ranges cannot prove the whole digest.
    content = Uint8Array.of(9,9,9,9); blob = new sdk.Blob(world.scope, expectedDigest);
    check((await world.blobs.readRange(blob, 0n, 4)).data[0] === 9);
    const corrupted = world.blobs.read(blob); check(!(await corrupted.next()).done); await rejects(() => corrupted.next(), sdk.ProtocolError);
    content = new Uint8Array(65543).fill(7); blob = new sdk.Blob(world.scope, await digest(content));
    const iterator = world.blobs.read(blob), count = requests.length; check(!(await iterator.next()).done); await iterator.return(); check(requests.length === count + 1);
    const changing = world.blobs.read(blob); await changing.next(); content = new Uint8Array(65544).fill(7); await rejects(() => changing.next(), sdk.ProtocolError);
    content = new Uint8Array(); blob = new sdk.Blob(world.scope, await digest(content));
    const empty = world.blobs.read(blob); check((await empty.next()).done);
    client.close();
    // A stalled producer holds a bounded slot, while world controls stay live.
    for (const mode of ["abort", "timeout", "close"]) {
      http = response; [client, world] = await open({ maxTransfers: 1 }); let started = false, returned = false;
      const chunks = { [Symbol.asyncIterator]() { return this; }, next() { started = true; return new Promise(() => {}); }, async return() { returned = true; return { done: true }; } };
      const abort = new AbortController(); const task = world.blobs.upload(chunks, { length: 1n, sha256: expectedDigest, signal: abort.signal, timeoutMs: mode === "timeout" ? 20 : 1000 }); void task.catch(() => {});
      await settle(() => started); check((await world.createEntity()).id === 7n);
      await rejects(() => world.blobs.readRange(new sdk.Blob(world.scope, expectedDigest), 0n, 1), sdk.BusyError);
      if (mode === "abort") abort.abort(); if (mode === "close") client.close();
      await rejects(() => task, mode === "abort" ? sdk.CancelledError : mode === "timeout" ? sdk.TimeoutError : sdk.ClosedError); check(returned); client.close();
    }
    // Empty producer chunks must yield to cancellation/timeouts rather than starve the event loop.
    http = response; [client, world] = await open(); let emptyReturned = false;
    const empties = { [Symbol.asyncIterator]() { return this; }, async next() { return { done: false, value: new Uint8Array() }; }, async return() { emptyReturned = true; return { done: true }; } };
    await rejects(() => world.blobs.upload(empties, { length: 0n, sha256: expectedDigest, timeoutMs: 20 }), sdk.TimeoutError); check(emptyReturned); client.close();
    // Abort a response stream while its next network frame is stalled.
    [client, world] = await open(); const abort = new AbortController(); let cancelled = false;
    http = async () => new Response(new ReadableStream({ start(c) { c.enqueue(Uint8Array.of(1)); }, cancel() { cancelled = true; } }),
      { status: 206, headers: { "content-length": "4", "content-range": "bytes 0-3/4", "x-framework-sha256": hex(expectedDigest) } });
    const task = world.blobs.readRange(new sdk.Blob(world.scope, expectedDigest), 0n, 4, { signal: abort.signal }); void task.catch(() => {});
    await new Promise(resolve => setTimeout(resolve, 0)); abort.abort(); await rejects(() => task, sdk.CancelledError); check(cancelled); client.close();
    // Request failures are sanitized, and local max-object limits apply to reads/uploads.
    http = async (_url, options) => await stalled(options); [client, world] = await open();
    const download = world.blobs.readRange(new sdk.Blob(world.scope, expectedDigest), 0n, 1, { timeoutMs: 20 }); await rejects(() => download, sdk.TimeoutError); client.close();
    http = response; [client, world] = await open({ maxBlobBytes: 0n });
    await rejects(() => world.blobs.uploadBytes(Uint8Array.of(1)), sdk.ValueError);
    content = Uint8Array.of(1); await rejects(async () => world.blobs.readRange(new sdk.Blob(world.scope, await digest(content)), 0n, 1), sdk.ProtocolError);
    client.close(); return { checks };
  } finally { clients.forEach(c => c.close()); globalThis.WebSocket = originalSocket; globalThis.fetch = originalFetch; }
}
