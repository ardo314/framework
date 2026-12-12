// Deterministic caller scope/channel/flow-control faults, shared by Node and a real browser.
export async function runStreamEdges(sdk, cbor, bundle) {
  let checks = 0;
  const check = (v, message = "stream peer assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type) => { try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); return error; } throw new Error(`expected ${type.name}`); };
  const settle = async predicate => {
    const deadline = performance.now() + 2000;
    while (!predicate()) { if (performance.now() > deadline) throw new Error("stream peer did not settle"); await new Promise(resolve => setTimeout(resolve, 0)); }
  };
  const canonical = value => JSON.stringify(value, (_, v) => v && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort()) : v);
  const rows = bundle.packages.map(p => [p.schema.package, p.fingerprint, new TextEncoder().encode(canonical(p.schema))]);
  const original = globalThis.WebSocket, clients = [], concrete = "test:typescript-streams@1.0.0/worker";
  let handler, latest;
  class Socket extends EventTarget {
    static OPEN = 1; readyState = 0; bufferedAmount = 0; frames = []; dispatch = 0n; calls = new Map(); answered = new Set(); total = 0n;
    constructor() { super(); latest = this; this.handler = handler; queueMicrotask(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }); }
    send(data) { const frame = cbor.decode(new Uint8Array(data)); this.frames.push(frame); this.handler(this, frame); }
    reply(frame, body, kind = 1n) { if (frame[4] === 20n) this.answered.add(frame[2]); this.message([1n, kind, frame[2], frame[3], frame[4], cbor.encode(body)]); }
    notify(operation, body, world = 1n) { this.message([1n, 3n, 0n, [world], BigInt(operation), cbor.encode(body)]); }
    message(frame) { const event = new Event("message"); Object.defineProperty(event, "data", { value: cbor.encode(frame).buffer }); this.dispatchEvent(event); }
    close() { this.readyState = 3; }
  }
  const normal = (socket, frame) => {
    const body = cbor.decode(frame[5]), operation = frame[4];
    if (operation === 0n) socket.reply(frame, [new Uint8Array(24), new Uint8Array([0, 1]), [1n, 2n], 1048576n, 32n, "framework-value-cbor-v1"]);
    else if (operation === 2n) socket.reply(frame, rows);
    else if (operation === 20n) {
      const dispatch = ++socket.dispatch; socket.calls.set(dispatch, frame);
      socket.notify(106, [frame[2], dispatch, 0n]);
      if (body[4] === "input" || body[4] === "nested-input") {
        socket.notify(107, [[dispatch, 0n, 1n], 0n, 65536n, 8n]); socket.notify(108, [[dispatch, 0n, 1n], 8n]);
      } else {
        socket.notify(107, [[dispatch, 1n, 1n], 0n, 65536n, 8n]); socket.reply(frame, [cbor.encode(1n)]);
      }
    } else if (operation === 28n) socket.reply(frame, []);
    else if (operation === 29n) { socket.total += cbor.decode(body[2]); socket.reply(frame, []); }
    else if (operation === 30n) {
      socket.reply(frame, []); const request = socket.calls.get(body[0][0]);
      if (!socket.answered.has(request[2])) socket.reply(request, [cbor.encode(socket.total)]);
      socket.notify(111, [body[0][0], 0n, "completed"]);
    } else if (operation === 31n || operation === 32n || operation === 21n) {
      const dispatch = operation === 21n ? [...socket.calls].find(([, f]) => f[2] === body[0])?.[0] : body[0][0];
      socket.reply(frame, operation === 21n ? true : []);
      const request = socket.calls.get(dispatch);
      if (request && !socket.answered.has(request[2])) socket.reply(request, ["cancelled", "cancelled"], 2n);
      if (dispatch) socket.notify(111, [dispatch, 0n, operation === 31n ? "completed" : "caller_cancelled"]);
    }
  };
  const open = async (options = {}) => {
    const client = await sdk.Client.connect("ws://example.invalid/v1/ws", "stream-peer-credential-00000000001", options); clients.push(client);
    const world = await client.world(1n); return { client, world, socket: latest, target: world.callable(concrete) };
  };
  globalThis.WebSocket = Socket;
  try {
    handler = normal;
    let { client, world, socket, target } = await open({ maxPending: 1 });
    let call = target.start("input", [1n]), scope = await call.streams(), sender = await scope.sender(1n);
    await rejects(() => world.createEntity(), sdk.BusyError);
    await sender.send(7n); await sender.close(); check(await call.result === 7n && await scope.ended() === "completed");
    check(socket.frames.every((f, i, frames) => i === 0 || f[2] > frames[i - 1][2]), "all traffic preserves request ID order");
    handler = (s, f) => {
      if (f[4] !== 20n) normal(s, f);
      else { s.calls.set(1n, f); s.notify(106, [f[2], 1n, 0n]); s.notify(107, [[1n, 0n, 1n], 0n, 65536n, 8n]); }
    };
    ({ client, socket, target } = await open()); call = target.start("input", [1n]); scope = await call.streams(); sender = await scope.sender(1n);
    const sending = rejects(() => sender.send(9n), sdk.StreamError);
    await rejects(() => sender.send(10n), sdk.BusyError);
    check(!socket.frames.some(f => f[4] === 29n), "a sender cannot send without credit");
    await scope.cancel(); await sending; check(scope.reason === "local_cancelled" && !client.closed);
    handler = normal; ({ client, socket, target } = await open()); call = target.start("output"); scope = await call.streams(); await call.result;
    const receiver = await scope.receiver(1n); await settle(() => socket.frames.some(f => f[4] === 28n));
    check(cbor.decode(socket.frames.find(f => f[4] === 28n)[5])[1] === 8n);
    socket.notify(109, [[1n, 1n, 1n], 1n, cbor.encode(7n)]); check((await receiver.next()).value === 7n);
    await settle(() => socket.frames.filter(f => f[4] === 28n).length === 2);
    check(cbor.decode(socket.frames.filter(f => f[4] === 28n)[1][5])[1] === 1n);
    socket.notify(110, [[1n, 1n, 1n], 2n, []]); check((await receiver.next()).done);
    check(await scope.ended() === "completed" && !client.closed);
    handler = (s, f) => f[4] === 32n ? s.reply(f, ["stream_ended", "retired selected channel"], 2n) : normal(s, f);
    ({ client, socket, target } = await open()); call = target.start("output"); scope = await call.streams(); await call.result;
    await scope.cancel(); check(socket.frames.some(f => f[4] === 21n) && !client.closed, "retired-channel cancellation falls back to the owning invocation");

    const badScopes = [f => [0n, 1n, 0n], f => [f[2] + 1n, 1n, 0n], f => [f[2], 0n, 0n], f => [f[2], 1n, 1n]];
    for (const make of badScopes) {
      handler = (s, f) => f[4] === 20n ? s.notify(106, make(f)) : normal(s, f);
      ({ client, target } = await open()); call = target.start("output"); await rejects(() => call.result, sdk.StreamError); check(client.closed);
    }
    handler = (s, f) => f[4] === 20n ? s.reply(f, [cbor.encode(1n)]) : normal(s, f);
    ({ client, target } = await open()); call = target.start("output"); await rejects(() => call.result, sdk.StreamError); check(client.closed);
    handler = (s, f) => {
      if (f[4] !== 20n) normal(s, f);
      else { s.notify(106, [f[2], 1n, 0n]); s.reply(f, [cbor.encode(1n)]); s.notify(111, [1n, 0n, "completed"]); }
    };
    ({ client, target } = await open()); call = target.start("output"); await call.result; check(client.closed, "declared channels require an Open before completion");

    const faults = [
      [106, s => [s.calls.get(1n)[2], 1n, 0n]],
      [107, () => [[1n, 1n, 1n], 0n, 65536n, 8n]],
      [107, () => [[1n, 1n, 2n], 1n, 65536n, 8n]],
      [107, () => [[1n, 1n, 0n], 0n, 65536n, 8n]],
      [107, () => [[1n, 2n, 2n], 0n, 65536n, 8n]],
      [107, () => [[1n, 1n, 2n], 0n, 0n, 8n]],
      [107, () => [[1n, 1n, 2n], 0n, 524289n, 8n]],
      [107, () => [[1n, 1n, 2n], 0n, 65536n, 0n]],
      [107, () => [[1n, 1n, 2n], 0n, 65536n, 257n]],
      [107, () => [[1n, 0n, 2n], 0n, 65536n, 8n]],
      [108, () => [[1n, 1n, 1n], 1n]],
      [109, () => [[1n, 1n, 1n], 2n, cbor.encode(1n)]],
      [109, () => [[1n, 0n, 1n], 1n, cbor.encode(1n)]],
      [109, () => [[2n, 1n, 1n], 1n, cbor.encode(1n)]],
      [109, () => [[1n, 1n, 1n], 1n, "not bytes"]],
      [109, () => [[1n, 1n, 1n], 1n, new Uint8Array(65537)]],
      [109, () => [[1n, 1n, 1n], 1n, cbor.encode(1n)], 2n],
      [110, () => [[1n, 1n, 1n], 1n, ["a", "b"]]],
      [110, () => [[1n, 1n, 1n], 1n, ["x".repeat(257)]]],
      [111, () => [1n, 1n, "world_stopped"]],
      [111, () => [1n, 0n, "completed"]],
      [111, () => [1n, 0n, "x".repeat(257)]],
    ];
    for (const [operation, make, handle] of faults) {
      handler = normal; ({ client, world, socket, target } = await open()); call = target.start("output"); scope = await call.streams(); await call.result;
      await settle(() => socket.frames.some(f => f[4] === 28n));
      const pending = rejects(() => world.createEntity(), sdk.ProtocolError);
      socket.notify(operation, make(socket), handle); await pending; check(client.closed && await scope.ended() === "transport_disconnected");
    }
    // Data before an actual grant, duplicate/over-window data and post-EOF data fail closed.
    handler = normal; ({ client, socket, target } = await open()); call = target.start("output");
    socket.notify(109, [[1n, 1n, 1n], 1n, cbor.encode(1n)]); check(client.closed);
    for (const tail of ["duplicate", "overflow", "after_eof"]) {
      handler = normal; ({ client, socket, target } = await open()); call = target.start("output"); scope = await call.streams(); await call.result;
      await settle(() => socket.frames.some(f => f[4] === 28n));
      if (tail === "after_eof") socket.notify(110, [[1n, 1n, 1n], 1n, []]);
      else socket.notify(109, [[1n, 1n, 1n], 1n, cbor.encode(1n)]);
      if (tail === "overflow") for (let n = 2n; n <= 9n; n++) socket.notify(109, [[1n, 1n, 1n], n, cbor.encode(n)]);
      else socket.notify(109, [[1n, 1n, 1n], 1n, cbor.encode(2n)]);
      check(client.closed);
    }
    for (const total of [7n, 17n, 16n]) {
      handler = normal; ({ client, socket, target } = await open()); call = target.start("input", [1n]); scope = await call.streams();
      socket.notify(108, [[1n, 0n, 1n], total]); check(client.closed);
    }
    handler = normal; ({ client, socket, target } = await open()); call = target.start("output"); scope = await call.streams(); await call.result;
    const invalid = await scope.receiver(1n); await settle(() => socket.frames.some(f => f[4] === 28n));
    socket.notify(109, [[1n, 1n, 1n], 1n, cbor.encode("wrong")]);
    await rejects(() => invalid.next(), sdk.ValueError); check(await scope.ended() === "invalid_stream_item");
    await settle(() => socket.frames.some(f => f[4] === 32n)); check(!client.closed);
    // Retired local argument IDs cannot be reintroduced by nested items.
    handler = (s, f) => f[4] === 29n ? s.reply(f, []) : normal(s, f);
    ({ client, socket, target } = await open()); call = target.start("nested-input", [1n]); scope = await call.streams(); sender = await scope.sender(1n);
    await sender.send(2n); await rejects(() => sender.send(2n), sdk.FrameworkError); check(!client.closed);
    await scope.cancel();
    // Successful method replies do not release live-scope admission.
    handler = normal; ({ client, target } = await open()); const scopes = [];
    for (let n = 0; n < 32; n++) { const current = target.start("output"); scopes.push(await current.streams()); await current.result; }
    await rejects(() => target.start("output"), sdk.BusyError); await scopes[0].cancel();
    const freed = target.start("output"); check(await freed.result === 1n); await freed.cancel();
    client.close(); check(await scopes[1].ended() === "transport_disconnected");
    // Explicit host refusal is not an uncertain admitted invocation.
    handler = (s, f) => f[4] === 20n ? s.reply(f, ["forbidden", "no"], 2n) : normal(s, f);
    ({ client, target } = await open()); call = target.start("output");
    await rejects(() => call.result, sdk.RemoteError); await rejects(() => call.streams(), sdk.RemoteError); check(!client.closed);
    handler = normal; ({ client, socket, target } = await open());
    const pre = new AbortController(); pre.abort(); const before = socket.frames.length;
    call = target.start("output", [], { signal: pre.signal }); await call.cancel();
    await rejects(() => call.result, sdk.StreamError); check(socket.frames.length === before && !client.closed);
    handler = (s, f) => { if (f[4] !== 20n) normal(s, f); };
    ({ client, socket, target } = await open()); call = target.start("input", [1n], { timeoutMs: 10 });
    await rejects(() => call.result, sdk.TimeoutError); await rejects(() => call.streams(), sdk.TimeoutError);
    await settle(() => socket.frames.some(f => f[4] === 21n)); client.close();
    return { checks };
  } finally { for (const client of clients) client.close(); globalThis.WebSocket = original; }
}
