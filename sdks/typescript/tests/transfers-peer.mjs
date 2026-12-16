// Fault injection uses the installed package in Node and a real browser.
export async function runTransferEdges(sdk, cbor, bundle, native) {
  let checks = 0, nativeChecks = 0;
  const check = (v, message = "HTTP peer assertion failed") => { checks++; if (!v) throw Error(message); };
  const rejects = async (action, type) => { try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); return error; } throw Error(`expected ${type.name}`); };
  const settle = async predicate => { const end = performance.now() + 3000; while (!predicate()) {
    if (performance.now() > end) throw Error("HTTP peer did not settle"); await new Promise(resolve => setTimeout(resolve, 0));
  } };
  const originalSocket = globalThis.WebSocket, originalFetch = globalThis.fetch, clients = [], network = [], staged = new Map();
  const limits = { maxBytes: 4 * 1024 * 1024 }, baseProfile = "framework-value-cbor-v1", profile = baseProfile + "+http-v1";
  const concrete = "test:typescript-transfers@1.0.0/fixture-worker", node = "test:typescript-transfers@1.0.0/node-worker";
  const small = Uint8Array.of(7, 9), large = new Uint8Array(600 * 1024), token = new Uint8Array(24).fill(17);
  const canonical = value => JSON.stringify(value, (_, v) => v && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort()) : v);
  const rows = bundle.packages.map(p => [p.schema.package, p.fingerprint, new TextEncoder().encode(canonical(p.schema))]);
  const hex = data => Array.from(data, b => b.toString(16).padStart(2, "0")).join("");
  const hash = async data => hex(new Uint8Array(await crypto.subtle.digest("SHA-256", new Uint8Array(data).buffer)));
  let latest, socketHandler, httpHandler, allocations = 0;
  class Socket extends EventTarget {
    static OPEN = 1; readyState = 0; bufferedAmount = 0; frames = []; responses = [];
    constructor() { super(); latest = this; allocations++; this.handler = socketHandler; queueMicrotask(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }); }
    send(data) { const frame = cbor.decode(new Uint8Array(data)); this.frames.push(frame); if (frame[1] !== 0n) this.responses.push(frame); else this.handler(this, frame); }
    message(frame) { const event = new Event("message"); Object.defineProperty(event, "data", { value: cbor.encode(frame).buffer }); this.dispatchEvent(event); }
    reply(frame, body, kind = 1n) { this.message([1n, kind, frame[2], frame[3], frame[4] & 0x7fffn, cbor.encode(body)]); }
    reference(frame, data, changes = {}) {
      const result = [1n, 1n, frame[2], frame[3], 0x8014n, cbor.encode([token, BigInt(data.length)])];
      for (const [index, value] of Object.entries(changes)) result[index] = value; this.message(result);
    }
    notify(op, body) { this.message([1n, 3n, 0n, [1n], BigInt(op), cbor.encode(body)]); }
    close() { this.readyState = 3; }
  }
  const normal = (socket, frame) => {
    const operation = Number(frame[4] & 0x7fffn), encoded = frame[5];
    const body = frame[4] & 0x8000n ? staged.get(hex(cbor.decode(encoded)[0])) : cbor.decode(encoded);
    if (operation === 0) socket.reply(frame, [new Uint8Array(24), body[3], [1n, 2n], 1048576n, 32n, body[2].includes(profile) ? profile : baseProfile]);
    else if (operation === 2) socket.reply(frame, rows);
    else if (operation === 4) socket.reply(frame, 7n);
    else if (operation === 16 || operation === 34 || operation === 15) socket.reply(frame, [1n, 1n]);
    else if (operation === 21) socket.reply(frame, true);
    else if (operation === 20) {
      const args = cbor.decode(body[5], limits); socket.reply(frame, [cbor.encode(args[0] ?? small, limits)]);
    } else socket.reply(frame, []);
  };
  const success = async data => new Response(new Uint8Array(data), { headers: { "content-length": String(data.length), "x-framework-sha256": await hash(data) } });
  const defaultHttp = async (url, options) => {
    if (options.method === "PUT") {
      const data = new Uint8Array(options.body); check(await hash(data) === options.headers["x-framework-sha256"]);
      staged.set(url.split("/").at(-1), cbor.decode(data, limits)); return new Response(null, { status: 201 });
    }
    if (options.method === "DELETE") return new Response(null, { status: 204 });
    return await success(cbor.encode([cbor.encode(small)]));
  };
  const stalled = options => new Promise((_, reject) => {
    if (options.signal.aborted) reject(new DOMException("aborted", "AbortError"));
    else options.signal.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")), { once: true });
  });
  const open = async (options = {}) => {
    const client = await sdk.Client.connect("ws://example.invalid/v1/ws?ignored=1", "private-grant-boundary-credential-00000001", options); clients.push(client);
    return [client, await client.world(1n), latest];
  };
  globalThis.WebSocket = Socket;
  globalThis.fetch = async (url, options) => { network.push({ url, options }); return await httpHandler(url, options); };
  try {
    socketHandler = normal; httpHandler = defaultHttp;
    for (const options of [{ maxBulkBytes: 0 }, { maxBulkBytes: 2 ** 31 + 1 }, { maxTransfers: 0 }, { maxTransfers: 257 }, { httpTransfers: "yes" }])
      await rejects(() => open(options), sdk.ValueError);
    check(allocations === 0);
    socketHandler = (s, f) => f[4] === 0n ? s.reply(f, [new Uint8Array(24), cbor.decode(f[5])[3], [1n], 1048576n, 32n, profile]) : normal(s, f);
    await rejects(() => open({ httpTransfers: false }), sdk.ProtocolError);
    socketHandler = normal;
    let [client, world, socket] = await open();
    check((await world.callable(concrete).call("echo", [small]))[0] === 7 && network.length === 0);
    check((await world.callable(concrete).call("echo", [large])).length === large.length);
    // Uploads carry complete operation bodies; under-frame inline replies remain valid.
    check(network.some(n => n.options.method === "PUT")); client.close();
    // Upload preparation retains no request ID and has bounded independent admission.
    network.length = 0; [client, world, socket] = await open({ maxTransfers: 1, maxPending: 1 });
    let started = false;
    httpHandler = async (url, options) => { if (options.method === "PUT") { started = true; return await stalled(options); } return await defaultHttp(url, options); };
    const abort = new AbortController(), upload = world.callable(concrete).call("echo", [large], { signal: abort.signal }); void upload.catch(() => {});
    await settle(() => started); check(socket.frames.filter(f => (f[4] & 0x7fffn) === 20n).length === 0);
    check((await world.createEntity()).id === 7n);
    await rejects(() => world.callable(concrete).call("echo", [large]), sdk.BusyError);
    abort.abort(); await rejects(() => upload, sdk.CancelledError); await settle(() => network.some(n => n.options.method === "DELETE"));
    const ids = socket.frames.map(f => f[2]); check(ids.join() === "1,2,3", "preparation must not allocate invocation IDs");
    for (const { url, options } of network) {
      check(url.startsWith("http://example.invalid/v1/transfers/") && !url.includes("ignored") && !url.includes("private-grant"));
      check(options.headers["x-framework-session"] === "00".repeat(24) && options.redirect === "error" && options.credentials === "omit");
    }
    client.close();
    // Explicit stream-call cancellation also interrupts preparation before request-ID allocation.
    socketHandler = normal; [client, world, socket] = await open({ maxTransfers: 1 });
    let streamPutting = false;
    httpHandler = async (url, options) => {
      if (options.method === "PUT") { streamPutting = true; return await stalled(options); } return await defaultHttp(url, options);
    };
    const streamCall = world.callable("test:typescript-transfers@1.0.0/stream-worker").start("bridge", [large]);
    await settle(() => streamPutting); await streamCall.cancel(); await rejects(() => streamCall.result, sdk.StreamError);
    check(socket.frames.every(f => (f[4] & 0x7fffn) !== 20n)); client.close();
    // Explicit cancellation of an admitted stream call aborts a pending result download.
    let streamDownloading = false, streamStopped = false;
    socketHandler = (s, f) => {
      if (f[4] !== 20n) return normal(s, f);
      s.notify(106, [f[2], 1n, 0n]); s.reference(f, cbor.encode([cbor.encode(1n)]));
    };
    [client, world, socket] = await open();
    httpHandler = async (_url, options) => { streamDownloading = true; try { return await stalled(options); } finally { streamStopped = true; } };
    const downloadingStream = world.callable("test:typescript-transfers@1.0.0/stream-worker").start("bridge", [small]);
    await settle(() => streamDownloading); await downloadingStream.cancel(); await settle(() => streamStopped);
    await rejects(() => downloadingStream.result, sdk.StreamError); check(socket.frames.some(f => f[4] === 21n)); client.close();
    // Failed uploads never allocate an invocation ID, leak status bodies or follow redirects.
    for (const status of [307, 401, 403, 409, 410, 413, 422, 0]) {
      socketHandler = normal; [client, world, socket] = await open();
      httpHandler = async (_url, options) => {
        if (options.method === "DELETE") return new Response(null, { status: 204 });
        if (status === 0) throw Error("sensitive response text");
        return new Response("sensitive response text", { status, headers: { location: "https://untrusted.invalid/" } });
      };
      const error = await rejects(() => world.callable(concrete).call("echo", [large]), sdk.HttpError);
      check(error.status === status && !error.message.includes("sensitive"));
      check(socket.frames.length === 2 && !client.closed); client.close();
    }
    // A prepared upload must be withdrawn if the ordinary request capacity fills.
    socketHandler = (s, f) => { if (f[4] !== 4n) normal(s, f); }; httpHandler = defaultHttp;
    [client, world, socket] = await open({ maxPending: 1 }); const held = world.createEntity(); void held.catch(() => {});
    const deletedBefore = network.filter(n => n.options.method === "DELETE").length;
    await rejects(() => world.callable(concrete).call("echo", [large]), sdk.BusyError);
    await settle(() => network.filter(n => n.options.method === "DELETE").length > deletedBefore);
    check(socket.frames.every(f => f[4] !== 0x8014n)); client.close();
    // Slow downloads preserve the reader and retain the original request's slot.
    const data = cbor.encode([cbor.encode(small)]);
    socketHandler = (s, f) => (f[4] === 20n ? s.reference(f, data) : normal(s, f));
    [client, world, socket] = await open({ maxPending: 1 });
    let release, downloading = false;
    httpHandler = async (_url, options) => { downloading = true; await new Promise(resolve => { release = resolve; });
      check(options.headers["x-framework-world"] === "1" && options.headers["x-framework-kind"] === "1" && options.headers["x-framework-operation"] === "20");
      return await success(data);
    };
    const pending = world.callable(concrete).call("echo", [small]); await settle(() => downloading);
    await rejects(() => world.createEntity(), sdk.BusyError);
    const watch = world.observeLifecycle(), notice = watch.next(); socket.notify(100, [1n, 2n]); check(!(await notice).done); await watch.close();
    release(); check((await pending)[1] === 9); client.close();
    // HTTP failures reject only the affected wait, and response bodies/URLs stay private.
    for (const fault of ["hash", "digest", "length", "missing-length", "truncated", "overflow", "encoding", "redirect", "expired", "cbor"]) {
      [client, world, socket] = await open();
      httpHandler = async () => {
        const headers = { "content-length": String(data.length), "x-framework-sha256": await hash(data) }; let payload = data, status = 200;
        if (fault === "hash") headers["x-framework-sha256"] = "0".repeat(64);
        if (fault === "digest") headers["x-framework-sha256"] = "A".repeat(64);
        if (fault === "length") headers["content-length"] = String(data.length + 1);
        if (fault === "missing-length") delete headers["content-length"];
        if (fault === "truncated") payload = data.slice(1);
        if (fault === "overflow") payload = new Uint8Array(data.length + 1);
        if (fault === "encoding") headers["content-encoding"] = "gzip";
        if (fault === "redirect") { status = 307; headers.location = "http://secret.invalid/"; }
        if (fault === "expired") status = 404;
        if (fault === "cbor") { payload = new Uint8Array(data.length).fill(255); headers["x-framework-sha256"] = await hash(payload); }
        return new Response(payload, { status, headers });
      };
      const error = await rejects(() => world.callable(concrete).call("echo", [small]), ["redirect", "expired"].includes(fault) ? sdk.HttpError : sdk.ProtocolError);
      check(!error.message.includes("secret.invalid")); check(!client.closed); check((await world.createEntity()).id === 7n); client.close();
    }
    // Invalid descriptors fail closed before HTTP authority is exercised.
    for (const fault of ["kind", "world", "id", "operation", "token", "size", "zero", "duplicate", "inline-duplicate"]) {
      let fetched = 0;
      httpHandler = async (_url, options) => { fetched++; return await stalled(options); };
      socketHandler = (s, f) => {
        if (f[4] !== 20n) return normal(s, f);
        const changes = {};
        if (fault === "kind") changes[1] = 2n;
        if (fault === "world") changes[3] = [2n];
        if (fault === "id") changes[2] = f[2] + 1n;
        if (fault === "operation") changes[4] = 0x8004n;
        if (fault === "token") changes[5] = cbor.encode([new Uint8Array(23), 1n]);
        if (fault === "size") changes[5] = cbor.encode([token, 2147483649n]);
        if (fault === "zero") changes[5] = cbor.encode([token, 0n]);
        s.reference(f, data, changes);
        if (fault === "duplicate") s.reference(f, data);
        if (fault === "inline-duplicate") s.reply(f, [cbor.encode(small)]);
      };
      [client, world] = await open(); await rejects(() => world.callable(concrete).call("echo", [small]), sdk.ProtocolError);
      check(client.closed); if (!["duplicate", "inline-duplicate"].includes(fault)) check(fetched === 0);
    }
    // Both request abandonment and connection teardown abort outstanding HTTP I/O.
    socketHandler = (s, f) => f[4] === 20n ? s.reference(f, data) : normal(s, f);
    for (const mode of ["abort", "timeout", "close"]) {
      let started = false, ended = false;
      httpHandler = async (_url, options) => { started = true; try { return await stalled(options); } finally { ended = true; } };
      [client, world, socket] = await open(); const controller = new AbortController();
      const call = world.callable(concrete).call("echo", [small], { signal: controller.signal, timeoutMs: mode === "timeout" ? 20 : 1000 }); void call.catch(() => {});
      await settle(() => started);
      if (mode === "abort") controller.abort(); if (mode === "close") client.close();
      await rejects(() => call, mode === "abort" ? sdk.CancelledError : mode === "timeout" ? sdk.TimeoutError : sdk.ClosedError); await settle(() => ended);
      if (mode !== "close") check(socket.frames.some(f => f[4] === 21n)); client.close();
    }
    if (native) {
      const before = checks;
      socketHandler = normal; httpHandler = defaultHttp;
      [client, world, socket] = await open({ capabilities: [0, 3] }); let calls = 0;
      await native.register(world, node, (_context, _method, args) => { calls++; return args[0]; });
      const dispatchBody = id => [1n, [], node, world.schemas.fingerprint(node), "echo", world.codec.encode({ kind: "tuple", value: [{ kind: "list", value: { kind: "primitive", value: "u8" } }] }, [Uint8Array.of(Number(id))]), 10000n];
      const deferred = cbor.encode(dispatchBody(10)); let release, started = false;
      httpHandler = async () => { started = true; await new Promise(resolve => { release = resolve; }); return await success(deferred); };
      socket.message([1n, 0n, 10n, [1n], 0x8016n, cbor.encode([token, BigInt(deferred.length)])]); await settle(() => started);
      socket.message([1n, 0n, 11n, [1n], 22n, cbor.encode(dispatchBody(11))]);
      await settle(() => socket.responses.length === 1); check(socket.responses[0][2] === 11n);
      release(); await settle(() => socket.responses.length === 2); check(socket.responses[1][2] === 10n && calls === 2);
      // A cancellation received during download fences application admission.
      httpHandler = async (_url, options) => await stalled(options);
      socket.message([1n, 0n, 12n, [1n], 0x8016n, cbor.encode([token, BigInt(deferred.length)])]); socket.notify(101, [12n, "cancelled"]);
      await settle(() => socket.responses.length === 3); check(socket.responses[2][1] === 2n && calls === 2 && !client.closed);
      // A failed download reports a bounded dispatch failure without invoking the handler.
      httpHandler = async () => new Response(null, { status: 404 });
      socket.message([1n, 0n, 13n, [1n], 0x8016n, cbor.encode([token, BigInt(deferred.length)])]);
      await settle(() => socket.responses.length === 4); check(socket.responses[3][1] === 2n && calls === 2 && !client.closed);
      // Cancellation during a result PUT keeps the dispatch live until a bounded failure is sent.
      let putting = false; const deletes = network.filter(n => n.options.method === "DELETE").length;
      httpHandler = async (url, options) => {
        if (options.method === "PUT") {
          putting = true; check(options.headers["x-framework-operation"] === "22" && options.headers["x-framework-kind"] === "1");
          return await stalled(options);
        }
        return await defaultHttp(url, options);
      };
      const largeBody = dispatchBody(14); largeBody[5] = cbor.encode([large], limits);
      socket.message([1n, 0n, 14n, [1n], 22n, cbor.encode(largeBody)]); await settle(() => putting);
      socket.notify(101, [14n, "cancelled"]); await settle(() => socket.responses.length === 5);
      check(socket.responses[4][1] === 2n && !client.closed);
      await settle(() => network.filter(n => n.options.method === "DELETE").length > deletes);
      // A fresh admitted result can still use HTTP after the failed transfer.
      httpHandler = defaultHttp; largeBody[5] = cbor.encode([large], limits);
      socket.message([1n, 0n, 15n, [1n], 22n, cbor.encode(largeBody)]);
      await settle(() => socket.responses.length === 6); check(socket.responses[5][4] === 0x8016n && calls === 4);
      check(!client.closed); client.close(); nativeChecks = checks - before;
    }
    return { checks: checks - nativeChecks, nativeChecks };
  } finally { clients.forEach(c => c.close()); globalThis.WebSocket = originalSocket; globalThis.fetch = originalFetch; }
}
