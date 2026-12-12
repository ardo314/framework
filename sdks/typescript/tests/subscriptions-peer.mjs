// Reader-order, malformed-peer and bounded-consumer acceptance in Node and the browser.
export async function runSubscriptionEdges(sdk, cbor, bundle, generated) {
  let checks = 0;
  const check = (v, message = "subscription peer assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type) => {
    try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); return error; }
    throw new Error(`expected ${type.name}`);
  };
  const original = globalThis.WebSocket, clients = [];
  const canonical = value => JSON.stringify(value, (_, v) => v && typeof v === "object" && !Array.isArray(v)
    ? Object.fromEntries(Object.entries(v).sort()) : v);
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
  const hello = [new Uint8Array(24), new Uint8Array([0, 1]), [1n, 2n], 1048576n, 32n, "framework-value-cbor-v1"];
  const initial = frame => { const body = cbor.decode(frame[5]); return [body[1], []]; };
  const normal = (socket, frame) => {
    if (frame[4] === 0n) socket.reply(frame, hello);
    else if (frame[4] === 2n) socket.reply(frame, reflection);
    else if (frame[4] === 23n) socket.reply(frame, [frame[2], 0n, initial(frame)]);
    else if (frame[4] === 24n) socket.reply(frame, [frame[2], 0n, [[], [], [], []]]);
    else if (frame[4] === 25n) socket.reply(frame, true);
  };
  const open = async (options = {}) => {
    const client = await sdk.Client.connect("ws://example.invalid/v1/ws", "subscription-peer-credential-00000001", options);
    clients.push(client); const world = await client.world(1n); return { client, world, socket: latest };
  };
  const start = socket => socket.frames.findLast(f => f[4] === 23n || f[4] === 24n);
  const row = id => [id, []];
  globalThis.WebSocket = Socket;
  try {
    handler = normal;
    // Install inside synchronous reply validation, before an immediately following notification.
    handler = (socket, frame) => {
      normal(socket, frame);
      if (frame[4] === 23n) socket.notify(102, [frame[2], 1n, [row(1n)], [], []]);
    };
    let { client, world, socket } = await open();
    let feed = await world.subscribeQuery();
    check(feed.current.rows[0].entity.id === 1n && feed.sequence === 1n);
    check((await feed.next()).value.added[0].entity.scope === world.scope);
    const waiting = feed.next(); await rejects(() => feed.next(), sdk.BusyError);
    socket.notify(102, [start(socket)[2], 2n, [], [], [row(1n)]]);
    check((await waiting).value.updated.length === 1);
    const a = feed.close(), b = feed.close(); check(a === b && await a);
    check(socket.frames.filter(f => f[4] === 25n).length === 1 && feed.current === null && !feed.active);
    check((await feed.next()).done && !client.closed);
    // A notification after the successful cancellation fence is a protocol failure.
    socket.notify(102, [start(socket)[2], 3n, [], [], []]); check(client.closed);

    for (const make of [
      f => [f[2] + 1n, 0n, initial(f)], f => [f[2], 1n, initial(f)],
      f => [f[2], 0n, [[], [row(0n)]]], f => [f[2], 0n, [[], [row(2n), row(1n)]]],
    ]) {
      handler = (s, f) => f[4] === 23n ? s.reply(f, make(f)) : normal(s, f);
      ({ client, world } = await open()); await rejects(() => world.subscribeQuery(), sdk.ProtocolError); check(client.closed);
    }
    handler = (s, f) => f[4] === 23n ? s.notify(102, [f[2], 1n, [], [], []]) : normal(s, f);
    ({ client, world } = await open()); await rejects(() => world.subscribeQuery(), sdk.ProtocolError); check(client.closed);
    const faults = [
      [102, id => [id, 0n, [], [], []]], [102, id => [id, 2n, [], [], []]],
      [102, id => [id, 1n, [row(0n)], [], []]], [102, id => [id, 1n, [row(2n), row(1n)], [], []]],
      [102, id => [id, 1n, [row(1n)], [1n], []]], [102, id => [id, 1n, [], [1n], []]],
      [102, id => [id, 1n, [], [], [row(1n)]]], [102, id => [id + 1n, 1n, [], [], []]],
      [103, id => [id, 1n, [[], [], [], []]]], [102, id => [id, 1n, [], [], []], 2n],
      [104, id => [id, 0n, "event_gap", "slow_consumer"]], [104, id => [id, 0n, "resync_required", "invented"]],
    ];
    for (const [operation, make, handle] of faults) {
      handler = normal; ({ client, world, socket } = await open()); feed = await world.subscribeQuery();
      const read = rejects(() => feed.next(), sdk.ProtocolError);
      socket.notify(operation, make(start(socket)[2]), handle); await read;
      check(client.closed && feed.current === null && !feed.active);
    }
    // Terminal counters may skip discarded changes. No change follows a terminal.
    handler = normal; ({ client, world, socket } = await open()); feed = await world.subscribeQuery();
    const id = start(socket)[2]; socket.notify(102, [id, 1n, [row(1n)], [], []]);
    socket.notify(104, [id, 9n, "resync_required", "slow_consumer"]);
    const ended = await rejects(() => feed.next(), sdk.ObservationEnded);
    check(ended.code === "resync_required" && ended.cause === "slow_consumer" && feed.current === null && !client.closed);
    check(!await feed.close()); socket.notify(102, [id, 10n, [], [], []]); check(client.closed);

    // Overflow invalidates immediately and reserves unsubscribe admission while an ordinary request is stuck.
    handler = (s, f) => { if (f[4] !== 4n && f[4] !== 25n) normal(s, f); };
    ({ client, world, socket } = await open({ maxPending: 1 })); feed = await world.subscribeQuery();
    const creating = world.createEntity(); const creatingResult = rejects(() => creating, sdk.ClosedError);
    const overflowId = start(socket)[2];
    for (let n = 1n; n <= 9n; n++) socket.notify(102, [overflowId, n, [row(n)], [], []]);
    check(!feed.active && feed.current === null && feed.error.cause === "local_overflow");
    const cancel = socket.frames.findLast(f => f[4] === 25n); check(!!cancel && !client.closed);
    // A valid update already in flight is still decoded before acknowledgement.
    socket.notify(102, [overflowId, 10n, [], [], [row(1n)]]); check(!client.closed);
    const closing = feed.close(); socket.reply(cancel, true); check(await closing);
    check(socket.frames.filter(f => f[4] === 25n).length === 1);
    await rejects(() => feed.next(), sdk.ObservationEnded); client.close(); await creatingResult;

    handler = normal; ({ client, world, socket } = await open());
    const instances = await world.subscribeInstances(); const instanceId = start(socket)[2];
    socket.notify(103, [instanceId, 1n, [[], [], [], []]]);
    check((await instances.next()).value.snapshot.scope === world.scope);
    socket.notify(103, [instanceId, 2n, [[], [["missing", 2n]], [], []]]);
    check(client.closed && instances.current === null);
    handler = normal; ({ client, world, socket } = await open());
    const watcher = world.observeLifecycle(); check(watcher.current === null);
    const other = await client.world(2n), otherWatch = other.observeLifecycle();
    socket.notify(100, [1n, 1n]); check((await watcher.next()).value.scope === world.scope && otherWatch.current === null);
    for (let n = 2n; n <= 10n; n++) socket.notify(100, [1n, n]);
    check(watcher.error instanceof sdk.ObservationEnded && watcher.current === null && !client.closed);
    await rejects(() => watcher.next(), sdk.ObservationEnded); await otherWatch.close();
    const watchers = Array.from({ length: 16 }, () => world.observeLifecycle());
    await rejects(() => world.subscribeInstances(), sdk.BusyError);
    try { world.observeLifecycle(); throw new Error("expected capacity error"); } catch (error) { check(error instanceof sdk.BusyError); }
    await watchers[0].close(); const freed = await world.subscribeInstances(); check(freed.active);
    client.close(); check(freed.current === null && !freed.active);
    await rejects(() => watchers[1].next(), sdk.ClosedError);

    // A refused or unsent subscription does not poison the session; an abandoned sent request does.
    handler = (s, f) => f[4] === 24n ? s.reply(f, ["forbidden", "no"], 2n) : normal(s, f);
    ({ client, world } = await open()); for (let n = 0; n < 17; n++) await rejects(() => world.subscribeInstances(), sdk.RemoteError);
    check(!client.closed);
    const pre = new AbortController(); pre.abort(); await rejects(() => world.subscribeInstances({ signal: pre.signal }), sdk.CancelledError); check(!client.closed);
    handler = (s, f) => { if (f[4] !== 24n) normal(s, f); };
    ({ client, world } = await open()); await rejects(() => world.subscribeInstances({ timeoutMs: 10 }), sdk.TimeoutError); check(client.closed);
    // The response can arrive after the deadline before the event loop runs the timer.
    ({ client, world, socket } = await open());
    const lateInitial = world.subscribeInstances({ timeoutMs: 10 });
    const elapsed = performance.now() + 20; while (performance.now() < elapsed) { /* Model an occupied event loop. */ }
    socket.reply(start(socket), [start(socket)[2], 0n, [[], [], [], []]]);
    await rejects(() => lateInitial, sdk.TimeoutError); check(client.closed);
    ({ client, world } = await open()); const abort = new AbortController();
    const pending = world.subscribeInstances({ signal: abort.signal }); abort.abort();
    await rejects(() => pending, sdk.CancelledError); check(client.closed);

    for (const [response, type] of [
      [(s, f) => s.reply(f, ["forbidden", "no"], 2n), sdk.RemoteError],
      [(s, f) => s.reply(f, 1n), sdk.ProtocolError],
      [() => {}, sdk.TimeoutError],
    ]) {
      handler = (s, f) => f[4] === 25n ? response(s, f) : normal(s, f);
      ({ client, world } = await open()); feed = await world.subscribeQuery();
      await rejects(() => feed.close({ timeoutMs: 10 }), type);
      check(client.closed && feed.current === null); await rejects(() => feed.next(), type === sdk.ProtocolError ? sdk.ProtocolError : sdk.ClosedError);
    }
    // Admission counts pending subscription creation, not only completed entries.
    handler = (s, f) => { if (f[4] !== 24n) normal(s, f); };
    ({ client, world, socket } = await open());
    const pendingFeeds = Array.from({ length: 16 }, () => rejects(() => world.subscribeInstances(), sdk.RemoteError));
    await rejects(() => world.subscribeInstances(), sdk.BusyError);
    for (const frame of socket.frames.filter(f => f[4] === 24n)) socket.reply(frame, ["limit", "no"], 2n);
    await Promise.all(pendingFeeds); check(!client.closed);
    // A materialized observation has both row and encoded-byte bounds, even across many small changes.
    handler = (s, f) => f[4] === 23n ? s.reply(f, [f[2], 0n, [[], Array.from({ length: 4096 }, (_, i) => row(BigInt(i + 1)))]]) : normal(s, f);
    ({ client, world, socket } = await open()); feed = await world.subscribeQuery();
    socket.notify(102, [start(socket)[2], 1n, [row(4097n)], [], []]); check(client.closed && feed.current === null);
    handler = normal; ({ client, world, socket } = await open());
    const Label = generated.test_typescript_world_v1_0_0.label.Value;
    feed = await world.subscribeQuery({ project: [Label] });
    const large = cbor.encode(["x".repeat(200000)]);
    for (let n = 1n; n <= 6n; n++) socket.notify(102, [start(socket)[2], n, [[n, [[large]]]], [], []]);
    check(client.closed && feed.current === null);
    handler = normal; ({ client, world, socket } = await open());
    feed = await world.subscribeQuery({ project: Array(8).fill("test:sdk@1.0.0/counter") });
    for (let n = 0; n < 12; n++) {
      socket.notify(102, [start(socket)[2], BigInt(n + 1), Array.from({ length: 256 }, (_, i) =>
        [BigInt(n * 256 + i + 1), Array.from({ length: 8 }, () => [])]), [], []]);
      if (!client.closed) await feed.next();
    }
    check(client.closed && feed.current === null, "retained item work must remain bounded across changes");

    // Typed projection contracts fail before sending; all change cells use the captured generated table.
    handler = normal; ({ client, world, socket } = await open());
    const Counter = generated.test_sdk_v1_0_0.counter.Value;
    feed = await world.subscribeQuery({ project: [Counter, Counter.TYPE_ID] });
    socket.notify(102, [start(socket)[2], 1n, [[1n, [[cbor.encode([7n])], [cbor.encode([7n])]]]], [], []]);
    const cells = (await feed.next()).value.added[0].components;
    check(cells[0] instanceof Counter && cells[0].value === 7n && cells[1].value === 7n);
    socket.notify(102, [start(socket)[2], 2n, [], [], [[1n, [[cbor.encode(["wrong"])], []]]]]);
    check(client.closed && feed.current === null);
    return { checks };
  } finally { for (const client of clients) client.close(); globalThis.WebSocket = original; }
}
