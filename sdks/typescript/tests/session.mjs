// Deterministic peer faults exercise bounded admission, correlation and cleanup in both runtimes.
export async function runSessionEdges(sdk, cbor, bundle) {
  let checks = 0;
  const check = (v, message = "session assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type) => {
    try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); return; }
    throw new Error(`expected ${type.name}`);
  };
  const canonical = value => JSON.stringify(value, (_, v) => v && typeof v === "object" && !Array.isArray(v)
    ? Object.fromEntries(Object.entries(v).sort()) : v);
  const rows = bundle.packages.map(p => [p.schema.package, p.fingerprint, new TextEncoder().encode(canonical(p.schema))]);
  const token = "fake-session-boundary-credential-00000001", nativeSocket = globalThis.WebSocket;
  let handler, latest, allocations = 0;
  const clients = [];
  class PeerSocket extends EventTarget {
    static OPEN = 1;
    readyState = 0; bufferedAmount = 0; frames = []; binaryType = "blob";
    constructor() {
      super(); allocations++; latest = this; this.handler = handler;
      queueMicrotask(() => { if (this.readyState === 0) { this.readyState = 1; this.dispatchEvent(new Event("open")); } });
    }
    send(data) {
      const envelope = cbor.decode(new Uint8Array(data)); this.frames.push(envelope); this.handler(this, envelope);
    }
    message(data) { const event = new Event("message"); Object.defineProperty(event, "data", { value: data }); this.dispatchEvent(event); }
    reply(request, body, kind = 1n, edits = {}) {
      const envelope = [1n, kind, request[2], request[3], request[4], cbor.encode(body)];
      for (const [index, value] of Object.entries(edits)) envelope[index] = value;
      this.message(cbor.encode(envelope).buffer);
    }
    close() { if (this.readyState !== 3) { this.readyState = 3; queueMicrotask(() => this.dispatchEvent(new Event("close"))); } }
  }
  const hello = () => [new Uint8Array(24), new Uint8Array([0, 1]), [1n, 2n], 1048576n, 32n, "framework-value-cbor-v1"];
  const normal = (socket, envelope) => {
    if (envelope[4] === 0n) socket.reply(envelope, hello());
    else if (envelope[4] === 2n) socket.reply(envelope, rows);
    else socket.reply(envelope, 9n);
  };
  const connect = async (options = {}) => {
    const client = await sdk.Client.connect("ws://example.invalid/v1/ws", token, options); clients.push(client); return client;
  };
  globalThis.WebSocket = PeerSocket;
  try {
    handler = normal;
    for (const options of [{ timeoutMs: 0 }, { timeoutMs: NaN }, { maxPending: 0 }, { maxPending: 1.5 },
      { capabilities: [0, 0] }, { capabilities: [6] }, { limits: { maxBytes: 0 } }])
      await rejects(() => connect(options), options.limits ? sdk.ProtocolError : sdk.ValueError);
    await rejects(() => sdk.Client.connect("https://example.invalid", token), sdk.ValueError);
    await rejects(() => sdk.Client.connect("ws://user:pass@example.invalid", token), sdk.ValueError);
    await rejects(() => sdk.Client.connect("ws://example.invalid/#secret", token), sdk.ValueError);
    await rejects(() => sdk.Client.connect("ws://example.invalid", "short"), sdk.ValueError);
    const pre = new AbortController(); pre.abort(); await rejects(() => connect({ signal: pre.signal }), sdk.CancelledError);
    check(allocations === 0, "invalid inputs must not allocate a socket");
    for (const badHello of [[], [new Uint8Array(23), ...hello().slice(1)],
      [hello()[0], new Uint8Array([3]), ...hello().slice(2)],
      [hello()[0], hello()[1], [1n, 1n], ...hello().slice(3)],
      [...hello().slice(0, 3), 0n, 32n, hello()[5]],
      [...hello().slice(0, 4), 0n, hello()[5]], [...hello().slice(0, 5), "other-profile"]]) {
      handler = (socket, request) => socket.reply(request, badHello);
      await rejects(() => connect(), sdk.ProtocolError); check(latest.readyState === 3);
    }
    handler = socket => socket.message("text is not a binary envelope");
    await rejects(() => connect(), sdk.ProtocolError);
    handler = () => {}; await rejects(() => connect({ timeoutMs: 10 }), sdk.TimeoutError);
    check(latest.readyState === 3);
    const controller = new AbortController();
    const connecting = connect({ signal: controller.signal });
    queueMicrotask(() => controller.abort()); await rejects(() => connecting, sdk.CancelledError);

    // Out-of-order correlated replies are allowed; excess requests fail before sending.
    handler = (socket, request) => { if (request[4] !== 4n) normal(socket, request); };
    const client = await connect({ maxPending: 2 }), world = await client.world(1n), socket = latest;
    const first = world.createEntity(), second = world.createEntity();
    await rejects(() => world.createEntity(), sdk.BusyError);
    const requests = socket.frames.filter(f => f[4] === 4n); check(requests.length === 2);
    socket.reply(requests[1], 12n); socket.reply(requests[0], 11n);
    check((await first).id === 11n && (await second).id === 12n);
    const cancelled = new AbortController();
    const abandoned = world.createEntity({ signal: cancelled.signal }); cancelled.abort();
    await rejects(() => abandoned, sdk.CancelledError);
    await rejects(() => world.createEntity({ timeoutMs: 10 }), sdk.TimeoutError);
    await rejects(() => world.createEntity(), sdk.BusyError);
    const abandonedFrames = socket.frames.filter(f => f[4] === 4n).slice(2);
    check(abandonedFrames.length === 2, "abandoned work must not be replayed");
    for (const request of abandonedFrames) socket.reply(request, 13n);
    const admitted = world.createEntity(); socket.reply(socket.frames.at(-1), 14n); check((await admitted).id === 14n);
    check(socket.frames.every((f, index, list) => index === 0 || f[2] > list[index - 1][2]), "IDs are strictly increasing");
    socket.bufferedAmount = 1048576;
    await rejects(() => world.createEntity(), sdk.BusyError); socket.bufferedAmount = 0;
    const disconnected = world.createEntity(); socket.close(); await rejects(() => disconnected, sdk.ClosedError);
    check(client.closed); await rejects(() => world.createEntity(), sdk.ClosedError);
    // Negotiated admission can only narrow the local configured limit.
    handler = (socket, request) => {
      if (request[4] === 0n) { const response = hello(); response[4] = 1n; socket.reply(request, response); }
      else if (request[4] !== 4n) normal(socket, request);
    };
    const limited = await connect({ maxPending: 8 }), limitedWorld = await limited.world(1n);
    const held = limitedWorld.createEntity(); await rejects(() => limitedWorld.createEntity(), sdk.BusyError);
    limited.close(); await rejects(() => held, sdk.ClosedError);

    // A forged correlation or malformed body fails all pending callers and closes once.
    for (const fault of ["id", "world", "operation", "kind", "version", "error", "text", "oversized", "notification", "zero-entity"]) {
      handler = (socket, request) => { if (request[4] !== 4n) normal(socket, request); };
      const peer = await connect(), view = await peer.world(1n), raw = latest;
      const pending = view.createEntity(), request = raw.frames.at(-1);
      if (fault === "text") raw.message("invalid");
      else if (fault === "oversized") raw.message(new Uint8Array(1048577).buffer);
      else if (fault === "notification") raw.reply(request, [], 3n, { 2: 0n, 4: 999n });
      else if (fault === "error") raw.reply(request, [1n], 2n);
      else if (fault === "zero-entity") raw.reply(request, 0n);
      else raw.reply(request, 2n, fault === "kind" ? 0n : 1n,
        fault === "id" ? { 2: request[2] + 1n } : fault === "world" ? { 3: [2n] }
          : fault === "operation" ? { 4: 8n } : { 0: 2n });
      await rejects(() => pending, sdk.ProtocolError); check(peer.closed && raw.readyState === 3, fault);
    }
    for (const [operation, body] of [[5n, [1n]], [6n, [[new Uint8Array(), new Uint8Array()], new Uint8Array([1])]],
      [6n, [[], new Uint8Array()]], [7n, false], [8n, 1n]]) {
      handler = (socket, request) => request[4] === operation ? socket.reply(request, body) : normal(socket, request);
      const peer = await connect(), view = await peer.world(1n), entity = view.entity(1n);
      const action = operation === 5n ? () => view.deleteEntity(entity)
        : operation === 6n ? () => view.getComponent(entity, "t:e@1.0.0/ordered")
        : operation === 7n ? () => view.setComponent(entity, "t:e@1.0.0/ordered", { z: 1, a: "ok" })
        : () => view.removeComponent(entity, "t:e@1.0.0/ordered");
      await rejects(action, sdk.ProtocolError); check(peer.closed);
    }
    handler = normal;
    const notifications = await connect();
    latest.message(cbor.encode([1n, 3n, 0n, [1n], 100n, cbor.encode([2n, 9n])]).buffer);
    check(!notifications.closed, "unsolicited lifecycle broadcasts remain valid");
    const notificationWorld = await notifications.world(1n); check((await notificationWorld.createEntity()).id === 9n);
    // Framework errors remain correlated failures, and do not poison a healthy session.
    handler = (socket, request) => request[4] === 4n
      ? socket.reply(request, ["forbidden", "read-only"], 2n) : normal(socket, request);
    const remote = await connect(), remoteWorld = await remote.world(1n);
    await rejects(() => remoteWorld.createEntity(), sdk.RemoteError); check(!remote.closed);
    return { checks };
  } finally { for (const client of clients) client.close(); globalThis.WebSocket = nativeSocket; }
}
