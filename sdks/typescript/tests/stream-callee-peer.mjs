// Native-only admission, role, cleanup and cancellation-acknowledgement boundaries.
export async function runCalleeEdges(sdk, native, cbor, bundle) {
  let checks = 0;
  const check = (v, message = "callee stream peer assertion failed") => { checks++; if (!v) throw Error(message); };
  const rejects = async (action, type) => { try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); return; } throw Error(`expected ${type.name}`); };
  const settle = async predicate => {
    const deadline = performance.now() + 2000;
    while (!predicate()) { if (performance.now() > deadline) throw Error("callee peer did not settle"); await new Promise(resolve => setTimeout(resolve, 0)); }
  };
  const canonical = value => JSON.stringify(value, (_, v) => v && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort()) : v);
  const rows = bundle.packages.map(p => [p.schema.package, p.fingerprint, new TextEncoder().encode(canonical(p.schema))]);
  const concrete = "test:typescript-streams@1.0.0/node-worker", original = globalThis.WebSocket, clients = [];
  let handler, latest;
  class Socket extends EventTarget {
    static OPEN = 1; readyState = 0; bufferedAmount = 0; frames = []; replies = []; finished = new Set(); completed = new Set();
    constructor() { super(); latest = this; this.handler = handler; queueMicrotask(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }); }
    send(data) { const frame = cbor.decode(new Uint8Array(data)); this.frames.push(frame); this.handler(this, frame); }
    reply(frame, body, kind = 1n) { this.message([1n, kind, frame[2], frame[3], frame[4], cbor.encode(body)]); }
    notify(operation, body, world = 1n) { this.message([1n, 3n, 0n, [world], BigInt(operation), cbor.encode(body)]); }
    message(frame) { const event = new Event("message"); Object.defineProperty(event, "data", { value: cbor.encode(frame).buffer }); this.dispatchEvent(event); }
    dispatch(world, id, method = "input", args = [1n], edits = {}) {
      const body = [1n, [], concrete, world.schemas.fingerprint(concrete), method, cbor.encode(args), 30000n];
      for (const [index, value] of Object.entries(edits)) body[index] = value;
      this.message([1n, 0n, id, [world.scope.world], 22n, cbor.encode(body)]);
    }
    close() { this.readyState = 3; }
  }
  const complete = (socket, id) => {
    if (socket.finished.has(id) && socket.replies.some(f => f[2] === id) && !socket.completed.has(id)) {
      socket.completed.add(id); socket.notify(111, [id, 1n, "completed"]);
    }
  };
  const normal = (socket, frame) => {
    if (frame[1] !== 0n) { socket.replies.push(frame); complete(socket, frame[2]); return; }
    const operation = frame[4], body = cbor.decode(frame[5]);
    if (operation === 0n) socket.reply(frame, [new Uint8Array(24), new Uint8Array([0, 1, 3]), [1n, 2n], 1048576n, 32n, "framework-value-cbor-v1"]);
    else if (operation === 2n) socket.reply(frame, rows);
    else if (operation === 34n || operation === 15n) socket.reply(frame, [0n, 0n]);
    else if (operation === 28n) {
      socket.reply(frame, []); const key = body[0];
      socket.notify(109, [key, 1n, cbor.encode(key[0] * 10n)]); socket.notify(110, [key, 2n, []]);
    } else if (operation === 31n) { socket.reply(frame, []); socket.finished.add(body[0][0]); complete(socket, body[0][0]); }
    else if (operation === 29n || operation === 30n || operation === 32n) socket.reply(frame, []);
  };
  const open = async () => {
    const client = await sdk.Client.connect("ws://example.invalid/v1/ws", "callee-peer-credential-00000000001", { capabilities: [0, 1, 3] }); clients.push(client);
    return { client, world: await client.world(1n), socket: latest };
  };
  const admit = (socket, world, id, method = "input", args = [1n]) => {
    socket.notify(106, [0n, id, 1n]);
    if (method === "input") socket.notify(107, [[id, 0n, 1n], 1n, 65536n, 8n]);
    socket.dispatch(world, id, method, args);
  };
  globalThis.WebSocket = Socket;
  try {
    handler = normal;
    let { client, world, socket } = await open(), contexts = [];
    const implementation = async (context, method, args) => {
      contexts.push(context); check(context.world === world && context.codec.scope === world.scope && Object.isFrozen(context));
      if (method === "progress") { check(context.streams === undefined); return 5n; }
      let total = 0n; for await (const n of await context.streams.receiver(args[0])) total += n; return total;
    };
    await rejects(() => native.register(world, concrete, () => 1n), sdk.ValueError);
    const registration = await native.registerStreaming(world, concrete, implementation);
    check(socket.frames.some(f => f[4] === 34n) && !socket.frames.some(f => f[4] === 14n));
    admit(socket, world, 1n); admit(socket, world, 2n);
    await settle(() => socket.replies.length === 2 && socket.completed.size === 2);
    check(cbor.decode(cbor.decode(socket.replies.find(f => f[2] === 1n)[5])[0]) === 10n);
    check(cbor.decode(cbor.decode(socket.replies.find(f => f[2] === 2n)[5])[0]) === 20n);
    check(socket.frames.filter(f => f[4] === 28n).length === 2, "callee controls cannot coalesce across dispatches sharing handle 1");
    socket.dispatch(world, 3n, "progress", []); await settle(() => socket.replies.length === 3);
    check(cbor.decode(cbor.decode(socket.replies[2][5])[0]) === 5n && !client.closed);
    await registration.unregister(); await rejects(() => native.registerStreaming(world, concrete, implementation), sdk.ValueError);
    // Late already-admitted dispatch retains its immutable handler after unregister.
    admit(socket, world, 4n); await settle(() => socket.completed.has(4n)); check(!client.closed && contexts.length === 4);
    for (const fault of ["no_scope", "duplicate_scope", "wrong_world", "wrong_request", "wrong_fingerprint", "ordinary_scope", "malformed_arguments", "wrong_role"]) {
      handler = normal; ({ client, world, socket } = await open()); let invoked = false;
      await native.registerStreaming(world, concrete, () => { invoked = true; return 1n; });
      if (fault === "no_scope") socket.dispatch(world, 1n);
      else if (fault === "wrong_world") socket.notify(106, [0n, 1n, 1n], 2n);
      else if (fault === "wrong_request") socket.notify(106, [1n, 1n, 1n]);
      else {
        socket.notify(106, [0n, 1n, 1n]);
        if (fault === "duplicate_scope") socket.notify(106, [0n, 1n, 1n]);
        else if (fault === "wrong_fingerprint") socket.dispatch(world, 1n, "input", [1n], { 3: "sha256:" + "0".repeat(64) });
        else if (fault === "ordinary_scope") socket.dispatch(world, 1n, "progress", []);
        else if (fault === "malformed_arguments") socket.dispatch(world, 1n, "input", [0n]);
        else socket.notify(107, [[1n, 0n, 1n], 0n, 65536n, 8n]);
      }
      check(client.closed && !invoked, `invalid ${fault} must not reach implementation code`);
    }
    // A definitive refusal clears the stream admission permission for this world.
    handler = (s, f) => f[4] === 34n ? s.reply(f, ["forbidden", "no"], 2n) : normal(s, f);
    ({ client, world, socket } = await open()); await rejects(() => native.registerStreaming(world, concrete, () => 1n), sdk.RemoteError);
    check(!client.closed); socket.notify(106, [0n, 1n, 1n]); check(client.closed);
    // A returned method retains its AbortSignal, and acknowledges host cancellation once.
    handler = normal; ({ client, world, socket } = await open()); let context;
    await native.registerStreaming(world, concrete, ctx => { context = ctx; return 1n; });
    admit(socket, world, 1n, "output", []); await settle(() => socket.replies.length === 1);
    socket.notify(107, [[1n, 1n, 1n], 1n, 65536n, 8n]);
    socket.notify(111, [1n, 1n, "world_stopped"]); socket.notify(101, [1n, "world_stopped"]);
    check(context.signal.aborted && context.signal.reason === "world_stopped");
    check(socket.replies.length === 2 && socket.replies[1][1] === 2n);
    socket.notify(101, [1n, "world_stopped"]); check(socket.replies.length === 2 && !client.closed);
    socket.notify(101, [1n, "world_stopped"], 2n); check(client.closed, "retired cancellation remains world fenced");
    // Callees have no caller request ID: a retired selected key must try a sibling.
    handler = (s, f) => {
      if (f[4] !== 32n) return normal(s, f);
      const key = cbor.decode(f[5])[0];
      if (key[1] === 0n) s.reply(f, ["stream_ended", "selected key retired"], 2n);
      else { s.reply(f, []); s.notify(111, [key[0], 1n, "cancelled"]); }
    };
    ({ client, world, socket } = await open());
    await native.registerStreaming(world, concrete, ctx => { context = ctx; return 1n; });
    admit(socket, world, 1n, "duplex", [1n]);
    socket.notify(107, [[1n, 0n, 1n], 1n, 65536n, 8n]);
    await settle(() => socket.replies.length === 1);
    socket.notify(107, [[1n, 1n, 1n], 1n, 65536n, 8n]);
    context.signal.addEventListener("abort", () => { void context.streams.cancel(); }, { once: true });
    await context.streams.cancel();
    check(socket.frames.filter(f => f[4] === 32n).length === 2 && !socket.frames.some(f => f[4] === 21n) && !client.closed);
    check(context.signal.aborted && await context.streams.ended() === "local_cancelled");
    handler = normal; ({ client, world, socket } = await open());
    await native.registerStreaming(world, concrete, async ctx => { await rejects(() => ctx.streams.cancel(), sdk.ValueError); return null; });
    admit(socket, world, 1n, "empty", []); await settle(() => socket.replies.length === 1);
    socket.notify(111, [1n, 1n, "completed"]); check(!client.closed && !socket.frames.some(f => f[4] === 21n));
    // Method completion does not free native incoming slots until stream termination.
    handler = normal; ({ client, world, socket } = await open());
    await native.registerStreaming(world, concrete, () => 1n);
    for (let id = 1n; id <= 32n; id++) { admit(socket, world, id, "output", []); await settle(() => socket.replies.length === Number(id)); }
    admit(socket, world, 33n, "output", []); check(client.closed);
    return { checks };
  } finally { for (const client of clients) client.close(); globalThis.WebSocket = original; }
}
