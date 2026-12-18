export async function runEventEdges(sdk, cbor, bundle, generated, clone, stale, native) {
  let checks = 0;
  const check = (v, message = "event peer assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type) => { try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); return error; } throw new Error(`expected ${type.name}`); };
  const original = globalThis.WebSocket, clients = [], schema = generated.test_typescript_events_v1_0_0;
  const canonical = value => JSON.stringify(value, (_, v) => v && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort()) : v);
  const reflection = bundle.packages.map(p => [p.schema.package, p.fingerprint, new TextEncoder().encode(canonical(p.schema))]);
  let latest, handler;
  class Socket extends EventTarget {
    static OPEN = 1; readyState = 0; bufferedAmount = 0; frames = [];
    constructor() { super(); latest = this; this.handler = handler; queueMicrotask(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }); }
    send(data) { const frame = cbor.decode(new Uint8Array(data)); this.frames.push(frame); this.handler(this, frame); }
    reply(frame, body, kind = 1n) { this.message([1n, kind, frame[2], frame[3], frame[4], cbor.encode(body)]); }
    notify(operation, body, world = 1n) { this.message([1n, 3n, 0n, [world], BigInt(operation), cbor.encode(body)]); }
    message(frame) { const event = new Event("message"); Object.defineProperty(event, "data", { value: cbor.encode(frame).buffer }); this.dispatchEvent(event); }
    close() { this.readyState = 3; }
  }
  const normal = (socket, frame) => {
    if (frame[4] === 0n) socket.reply(frame, [new Uint8Array(24), new Uint8Array([0, 1]), [1n, 2n], 1048576n, 32n, "framework-value-cbor-v1"]);
    else if (frame[4] === 2n) socket.reply(frame, reflection);
    else if (frame[4] === 26n) socket.reply(frame, [frame[2], 0n, []]);
    else if (frame[4] === 25n) socket.reply(frame, true);
    else if (frame[4] === 27n) socket.reply(frame, []);
  };
  const open = async () => {
    const client = await sdk.Client.connect("ws://example.invalid/v1/ws", "event-peer-credential-00000000001"); clients.push(client);
    const world = await client.world(1n); return { client, world, socket: latest, source: schema.base.Events.Tick.source(world, schema.node_emitter.TYPE_ID) };
  };
  const start = socket => socket.frames.findLast(f => f[4] === 26n);
  globalThis.WebSocket = Socket;
  try {
    handler = (s, f) => { normal(s, f); if (f[4] === 26n) s.notify(105, [f[2], 1n, cbor.encode(7n)]); };
    let { client, world, socket, source } = await open(), feed = await source.subscribe();
    check((await feed.next()).value.payload === 7n && feed.sequence === 1n && feed.current === null);
    const address = cbor.decode(start(socket)[5]);
    check(address[0] === 1n && address[1].length === 0 && address[2] === schema.node_emitter.TYPE_ID && address[4] === schema.base.TYPE_ID && address[6] === "tick");
    await feed.close(); socket.notify(105, [start(socket)[2], 2n, cbor.encode(8n)]); check(client.closed);
    for (const make of [f => [f[2] + 1n, 0n, []], f => [f[2], 1n, []], f => [f[2], 0n, [1n]]]) {
      handler = (s, f) => f[4] === 26n ? s.reply(f, make(f)) : normal(s, f);
      ({ client, source } = await open()); await rejects(() => source.subscribe(), sdk.ProtocolError); check(client.closed);
    }
    const faults = [
      [105, id => [id, 0n, cbor.encode(1n)]], [105, id => [id, 2n, cbor.encode(1n)]],
      [105, id => [id, 1n, cbor.encode("wrong")]], [105, id => [id, 1n, new Uint8Array([0xff])]],
      [105, id => [id, 1n, "not bytes"]], [105, id => [id + 1n, 1n, cbor.encode(1n)]],
      [105, id => [id, 1n, cbor.encode(1n)], 2n], [103, id => [id, 1n, [[], [], [], []]]],
      [104, id => [id, 1n, "resync_required", "slow_consumer"]], [104, id => [id, 1n, "event_gap", "invented"]],
    ];
    for (const [operation, make, handle] of faults) {
      handler = normal; ({ client, socket, source } = await open()); feed = await source.subscribe();
      const read = rejects(() => feed.next(), sdk.ProtocolError);
      socket.notify(operation, make(start(socket)[2]), handle); await read; check(client.closed && !feed.active);
    }
    handler = normal; ({ client, socket, source } = await open()); feed = await source.subscribe();
    const id = start(socket)[2]; socket.notify(105, [id, 1n, cbor.encode(1n)]);
    socket.notify(104, [id, 9n, "event_gap", "slow_consumer"]);
    const gap = await rejects(() => feed.next(), sdk.ObservationEnded);
    check(gap.code === "event_gap" && gap.cause === "slow_consumer" && !client.closed && !feed.active);
    check(!await feed.close()); socket.notify(105, [id, 10n, cbor.encode(1n)]); check(client.closed);
    handler = (s, f) => { if (f[4] !== 25n) normal(s, f); };
    ({ client, socket, source } = await open()); feed = await source.subscribe();
    const overflowId = start(socket)[2]; for (let n = 1n; n <= 9n; n++) socket.notify(105, [overflowId, n, cbor.encode(n)]);
    check(!client.closed && feed.error.code === "event_gap" && feed.error.cause === "local_overflow");
    const cancel = socket.frames.findLast(f => f[4] === 25n); check(!!cancel);
    socket.notify(105, [overflowId, 10n, cbor.encode(10n)]); check(!client.closed);
    socket.reply(cancel, true); check(await feed.close()); await rejects(() => feed.next(), sdk.ObservationEnded);
    handler = normal; ({ client, world, socket } = await open());
    const typed = schema.diamond.Events.Changed.source(world, schema.node_emitter.TYPE_ID);
    feed = await typed.subscribe(); socket.notify(105, [start(socket)[2], 1n, cbor.encode([9007199254740993n, 1n])]);
    const value = (await feed.next()).value.payload; check(value instanceof schema.reading.Reading && value.owner.scope === world.scope && value.value === 9007199254740993n);
    await feed.close(); const copied = clone.test_typescript_events_v1_0_0.base.Events.Changed.source(world, schema.node_emitter.TYPE_ID);
    feed = await copied.subscribe(); socket.notify(105, [start(socket)[2], 1n, cbor.encode([7n, 1n])]);
    check((await feed.next()).value.payload instanceof clone.test_typescript_events_v1_0_0.reading.Reading); await feed.close();
    const before = socket.frames.length;
    await rejects(() => stale.test_typescript_events_v1_0_0.base.Events.Tick.source(world, schema.node_emitter.TYPE_ID), sdk.ValueError);
    await rejects(() => world.callable(schema.node_emitter.TYPE_ID).event("unknown"), sdk.ValueError);
    await rejects(() => world.callable(schema.node_emitter.TYPE_ID).event("tick", schema.unrelated.TYPE_ID), sdk.ValueError);
    check(socket.frames.length === before);
    const shared = checks;
    if (native) {
      await native.publish(typed, new schema.reading.Reading({ value: 7n, owner: world.entity(1n) }));
      const frame = socket.frames.at(-1), publication = cbor.decode(frame[5]);
      check(frame[4] === 27n && cbor.decode(publication[1])[0] === 7n);
      await rejects(() => native.publish(typed, { value: 7n, owner: world.entity(1n) }), sdk.ValueError);
      await rejects(() => native.publish(typed, new clone.test_typescript_events_v1_0_0.reading.Reading({ value: 7n, owner: world.entity(1n) })), sdk.ValueError);
      await rejects(() => native.publish({}, 7n), sdk.ValueError);
      const foreign = await client.world(2n);
      await rejects(() => native.publish(typed, new schema.reading.Reading({ value: 7n, owner: foreign.entity(1n) })), sdk.ValueError);
      await rejects(() => native.publish(schema.base.Events.Tick.source(world, schema.node_emitter.TYPE_ID), "wrong"), sdk.ValueError);
      handler = (s, f) => f[4] === 27n ? s.reply(f, [1n]) : normal(s, f);
      ({ client, source } = await open()); await rejects(() => native.publish(source, 7n), sdk.ProtocolError); check(client.closed);
    }
    return { checks: shared, nativeChecks: checks - shared };
  } finally { for (const client of clients) client.close(); globalThis.WebSocket = original; }
}
