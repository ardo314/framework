// Deterministic peer faults exercise bounded admission, correlation and cleanup in both runtimes.
export async function runSessionEdges(sdk, cbor, bundle, adapters) {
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

    const ORDERED = "t:e@1.0.0/ordered", PARENT = "test:typescript-world@1.0.0/parent";
    const encoded = cbor.encode([7n, "ok"]);
    const queryReply = view => [[[ORDERED, view.schemas.fingerprint(ORDERED)]], [[1n, [[encoded]]]]];
    // Validate echoed projection identities/fingerprints, root uniqueness and every optional cell.
    for (const corrupt of [
      () => [], body => [[], body[1]], body => [[[ORDERED, "sha256:wrong"]], body[1]],
      body => [[["t:e@1.0.0/vectors", body[0][0][1]]], body[1]],
      body => [body[0], [body[1][0], body[1][0]]],
      body => [body[0], [[2n, [[encoded]]], [1n, [[encoded]]]]],
      body => [body[0], [[0n, [[encoded]]]]], body => [body[0], [[-1n, [[encoded]]]]],
      body => [body[0], [[1n, []]]], body => [body[0], [[1n, [[[encoded, encoded]]]]]],
      body => [body[0], [[1n, [[encoded, encoded]]]]], body => [body[0], [[1n, [encoded]]]],
      body => [body[0], [[1n, [["not bytes"]]]]], body => [body[0], [[1n, [[new Uint8Array([0xff])]]]]],
      body => [body[0], [[1n, [[cbor.encode([65536n, "overflow"])]]]]],
    ]) {
      handler = (socket, request) => { if (request[4] !== 9n) normal(socket, request); };
      const peer = await connect(), view = await peer.world(1n), raw = latest;
      const waiting = view.query({ project: [ORDERED] }), request = raw.frames.at(-1);
      raw.reply(request, corrupt(queryReply(view)));
      await rejects(() => waiting, sdk.ProtocolError); check(peer.closed);
    }
    // A caller can mutate its input objects after send without changing decoding context.
    handler = (socket, request) => { if (request[4] !== 9n) normal(socket, request); };
    const snapshotClient = await connect(), snapshotWorld = await snapshotClient.world(1n), raw = latest;
    const project = [ORDERED], filterEntities = [snapshotWorld.entity(1n)], input = { project, filter: { entities: filterEntities } };
    const waiting = snapshotWorld.query(input), request = raw.frames.at(-1);
    project[0] = "t:e@1.0.0/vectors"; filterEntities.length = 0; input.filter.entities = [];
    raw.reply(request, queryReply(snapshotWorld));
    const result = await waiting;
    check(result.columns[0].typeId === ORDERED && result.rows[0].components[0].z === 7);
    check(cbor.decode(request[5])[0][3][0][0] === 1n, "entity restriction must be snapshotted");
    const count = raw.frames.length;
    for (const query of [null, [], { filter: null }, { filter: { all: null } }, { project: null }, { related: null },
      { filter: { all: [null] } }, { filter: { all: [{ kind: "system", typeId: ORDERED }] } },
      { project: new Array(1) }, { related: [{ path: [{ typeId: PARENT }], target: null }] },
      { related: [{ path: Array(4097).fill({ typeId: PARENT }) }] },
      { related: Array(9).fill({ path: Array(4096).fill({ typeId: PARENT }) }) },
      { filter: { entities: [new sdk.Entity(new sdk.Scope(1n), 1n)] } },
    ]) await rejects(() => snapshotWorld.query(query), sdk.ValueError);
    check(raw.frames.length === count, "invalid plans must fail before send");
    // Even after a caller stops waiting, late data must satisfy its original plan.
    await rejects(() => snapshotWorld.query({ project: [ORDERED] }, { timeoutMs: 10 }), sdk.TimeoutError);
    raw.reply(raw.frames.at(-1), [[], []]); check(snapshotClient.closed);

    for (const body of [false, [[0n, PARENT, 1n]], [[1n, PARENT, 0n]], [[1n, ORDERED, 1n]],
      [[1n, "unknown:package@1.0.0/parent", 1n]], [[1n, PARENT, 2n], [1n, PARENT, 2n]], [[1n, 2n, 3n]], [[1n, PARENT]]]) {
      handler = (socket, request) => request[4] === 18n ? socket.reply(request, body) : normal(socket, request);
      const peer = await connect(), view = await peer.world(1n);
      await rejects(() => view.relationships(), sdk.ProtocolError); check(peer.closed);
    }
    handler = (socket, request) => request[4] === 18n ? socket.reply(request, []) : normal(socket, request);
    const mutation = await connect(), mutationWorld = await mutation.world(1n);
    await rejects(() => mutationWorld.addRelationship(mutationWorld.entity(1n), PARENT, mutationWorld.entity(2n)), sdk.ProtocolError);
    check(mutation.closed);

    const MARKER = "test:typescript-world@1.0.0/marker", SERVICE = "test:typescript-world@1.0.0/singleton", SYSTEM = "test:typescript-world@1.0.0/processing";
    const diagnostics = () => [[[1n, MARKER, 1n]], [[SERVICE, 2n]], [[SYSTEM, 1n]], [[0n, ""], [1n, ""], [2n, "fixture failure"]]];
    for (const bad of [[], [3n, 1n], [-1n, 1n], [true, 1n], [1n, -1n], [1n, "1"], [1n, 1n, 2n]]) {
      handler = (socket, request) => request[4] === 16n ? socket.reply(request, bad) : normal(socket, request);
      const peer = await connect(), view = await peer.world(1n);
      await rejects(() => view.lifecycle(), sdk.ProtocolError); check(peer.closed);
    }
    for (const corrupt of [
      () => [], body => [false, ...body.slice(1)],
      body => [[...body[0], body[0][0]], ...body.slice(1)],
      body => [[[0n, MARKER, 1n]], ...body.slice(1)], body => [[[2n, MARKER, 1n]], ...body.slice(1)],
      body => [[[1n, SERVICE, 1n]], ...body.slice(1)], body => [[[1n, MARKER, 0n]], ...body.slice(1)],
      body => [[[1n, MARKER, 3n]], ...body.slice(1)], body => [[[1n, MARKER]], ...body.slice(1)],
      body => [body[0], [...body[1], body[1][0]], ...body.slice(2)],
      body => [body[0], [[SYSTEM, 1n]], ...body.slice(2)],
      body => [body[0], [[SERVICE, false]], ...body.slice(2)],
      body => [body[0], body[1], [[SERVICE, 1n]], body[3]],
      body => [body[0], body[1], [...body[2], body[2][0]], body[3]],
      body => [body[0], body[1], [["unknown:package@1.0.0/system", 1n]], body[3]],
      body => [...body.slice(0, 3), [[3n, ""]]], body => [...body.slice(0, 3), [[true, ""]]],
      body => [...body.slice(0, 3), [[0n, "not pending"]]], body => [...body.slice(0, 3), [[1n, "not ready"]]],
      body => [...body.slice(0, 3), [[2n, "😀".repeat(1025)]]], body => [...body.slice(0, 3), [[2n, false]]],
    ]) {
      handler = (socket, request) => request[4] === 19n ? socket.reply(request, corrupt(diagnostics())) : normal(socket, request);
      const peer = await connect(), view = await peer.world(1n);
      await rejects(() => view.instances(view.entity(1n)), sdk.ProtocolError); check(peer.closed);
    }
    for (const [operation, reply] of [[10n, false], [11n, []], [12n, false], [13n, []]]) {
      handler = (socket, request) => request[4] === operation ? socket.reply(request, reply) : normal(socket, request);
      const peer = await connect(), view = await peer.world(1n);
      const action = operation === 10n ? () => view.attachBehaviour(view.entity(1n), MARKER)
        : operation === 11n ? () => view.detachBehaviour(view.entity(1n), MARKER)
        : operation === 12n ? () => view.declareSystem(SYSTEM) : () => view.removeService(SERVICE);
      await rejects(action, sdk.ProtocolError); check(peer.closed);
    }
    handler = (socket, request) => request[4] === 19n ? socket.reply(request,
      [...diagnostics().slice(0, 3), [[2n, "😀".repeat(1024)], [0n, ""], [0n, ""]]])
      : request[4] === 16n ? socket.reply(request, [2n, (1n << 64n) - 1n]) : normal(socket, request);
    const valid = await connect(), validWorld = await valid.world(1n), validSocket = latest;
    const life = await validWorld.lifecycle(), instances = await validWorld.instances();
    check(life.state === sdk.WorldState.Paused && life.generation === (1n << 64n) - 1n && life.scope === validWorld.scope);
    check(instances.reports[0].message.length === 2048 && instances.reports.length === 3, "UTF-8 diagnostic bounds and indistinguishable reports");
    check(instances.behaviours[0].address.entity.scope === validWorld.scope && instances.services[0].availability === sdk.Availability.Available);
    const before = validSocket.frames.length;
    for (const action of [4, -1, 1n, "1", true, null, NaN]) await rejects(() => validWorld.lifecycle(action), sdk.ValueError);
    for (const action of [
      () => validWorld.instances(null), () => validWorld.instances(new sdk.Entity(new sdk.Scope(1n), 1n)),
      () => validWorld.attachBehaviour(validWorld.entity(1n), SERVICE), () => validWorld.declareSystem(SERVICE),
      () => validWorld.declareService(MARKER), () => validWorld.removeSystem(ORDERED),
    ]) await rejects(action, sdk.ValueError);
    check(validSocket.frames.length === before, "invalid declarations/contexts/actions fail before send");
    for (const operation of [16n, 19n]) {
      handler = (socket, request) => { if (request[4] !== operation) normal(socket, request); };
      const peer = await connect(), view = await peer.world(1n), raw = latest;
      await rejects(() => operation === 16n ? view.lifecycle(sdk.LifecycleAction.Start, { timeoutMs: 10 })
        : view.instances(undefined, { timeoutMs: 10 }), sdk.TimeoutError);
      raw.reply(raw.frames.at(-1), []); check(peer.closed, "late diagnostics/lifecycle replies must be validated");
    }
    const ADDED = "test:typescript@2.0.0", reduced = rows.filter(row => row[0] !== ADDED);
    const sourceRows = values => values.map(([id, fingerprint]) => [id, fingerprint, new TextEncoder().encode("compiler input is not parsed by TypeScript")]);
    for (const corrupt of [
      () => [], values => [...values, values[0]], values => [["invalid", values[0][1], values[0][2]], ...values.slice(1)],
      values => [[values[0][0], "sha256:bad", values[0][2]], ...values.slice(1)],
      values => [[values[0][0], "sha256:" + "0".repeat(64), values[0][2]], ...values.slice(1)],
      values => [[values[0][0], values[0][1], new Uint8Array([255])], ...values.slice(1)],
      values => [[values[0][0], values[0][1], "not bytes"], ...values.slice(1)],
    ]) {
      handler = (socket, request) => request[4] === 33n ? socket.reply(request, corrupt(sourceRows(rows))) : normal(socket, request);
      const peer = await connect(), view = await peer.world(1n);
      await rejects(() => view.schemaSources(), sdk.ProtocolError); check(peer.closed);
    }
    handler = (socket, request) => request[4] === 33n ? socket.reply(request, sourceRows(rows))
      : request[4] === 3n ? socket.reply(request, []) : normal(socket, request);
    const control = await connect(), controlWorld = await control.world(1n), controlRaw = latest;
    const returnedSources = await controlWorld.schemaSources();
    check(Object.isFrozen(returnedSources) && returnedSources[0].source === "compiler input is not parsed by TypeScript");
    const frameCount = controlRaw.frames.length;
    for (const input of [[], new Array(1), [1], null, "source", Array(17).fill("source"), ["\ud800"], ["x".repeat(262145)], ["😀".repeat(65537)]])
      await rejects(() => controlWorld.installSchemas(input), sdk.ValueError);
    check(controlRaw.frames.length === frameCount, "invalid installation input fails before send");
    const installationSources = ["package test:snapshot@1.0.0; component counter { value: u64 }"];
    const installation = controlWorld.installSchemas(installationSources); installationSources[0] = "mutated"; await installation;
    check(cbor.decode(controlRaw.frames.at(-1)[5])[0][0].includes("test:snapshot"));
    handler = (socket, request) => request[4] === 3n ? socket.reply(request, false) : normal(socket, request);
    const invalidAck = await connect(), invalidAckWorld = await invalidAck.world(1n);
    await rejects(() => invalidAckWorld.installSchemas(["source"]), sdk.ProtocolError); check(invalidAck.closed);

    // Two replies can finish verification out of order without rolling back a newer view.
    let reflectionHeld = false;
    handler = (socket, request) => request[4] === 2n
      ? (reflectionHeld ? undefined : socket.reply(request, reduced)) : normal(socket, request);
    const refresh = await connect(), view = await refresh.world(1n), refreshRaw = latest, initialCodec = view.codec;
    reflectionHeld = true;
    const older = view.refreshSchemas(), firstRefresh = refreshRaw.frames.at(-1);
    const newer = view.refreshSchemas(), secondRefresh = refreshRaw.frames.at(-1);
    refreshRaw.reply(secondRefresh, rows); const expanded = await newer;
    refreshRaw.reply(firstRefresh, reduced); check(await older === expanded && view.schemas === expanded);
    check(view.codec.scope === initialCodec.scope && view.codec !== initialCodec && view === await refresh.world(1n));
    check(expanded.component(ADDED + "/counter").length === 1);
    const beforeFailure = view.codec;
    const shrink = view.refreshSchemas(); refreshRaw.reply(refreshRaw.frames.at(-1), reduced);
    await rejects(() => shrink, sdk.ValueError); check(!refresh.closed && view.codec === beforeFailure);
    const mismatch = view.refreshSchemas();
    refreshRaw.reply(refreshRaw.frames.at(-1), rows.map((row, i) => i ? row : [row[0], "sha256:" + "0".repeat(64), row[2]]));
    await rejects(() => mismatch, sdk.ValueError); check(!refresh.closed && view.codec === beforeFailure);

    // Requests admitted against an old schema cannot accept newly introduced concrete types.
    const WIRING = "demo:device@1.0.0/wiring", NEW_WORKER = ADDED + "/worker";
    const wiring = cbor.encode([[1n, NEW_WORKER], "demo:device@1.0.0/local-storage"]);
    for (const operation of [6n, 9n, 18n, 19n]) {
      let loaded = false;
      handler = (socket, request) => {
        if (request[4] === 2n) { socket.reply(request, loaded ? rows : reduced); loaded = true; }
        else if (![6n, 9n, 18n, 19n].includes(request[4])) normal(socket, request);
      };
      const peer = await connect(), oldView = await peer.world(1n), raw = latest;
      const waiting = operation === 6n ? oldView.getComponent(oldView.entity(1n), WIRING)
        : operation === 9n ? oldView.query({ project: [WIRING] })
        : operation === 18n ? oldView.relationships() : oldView.instances();
      const request = raw.frames.at(-1); await oldView.refreshSchemas();
      const body = operation === 6n ? [[wiring], new Uint8Array([1])]
        : operation === 9n ? [[[WIRING, oldView.schemas.fingerprint(WIRING)]], [[1n, [[wiring]]]]]
        : operation === 18n ? [[1n, ADDED + "/parent", 2n]] : [[[1n, NEW_WORKER, 1n]], [], [], []];
      raw.reply(request, body); await rejects(() => waiting, operation === 6n ? sdk.ValueError : sdk.ProtocolError);
    }

    // Hold actual Web Crypto verification to exercise admission, independent reading,
    // deadlines, cancellation, disconnect and duplicate replies during validation.
    for (const mode of ["success", "timeout", "cancel", "close", "duplicate"]) {
      let loaded = false;
      handler = (socket, request) => {
        if (request[4] === 2n) { if (!loaded) { loaded = true; socket.reply(request, reduced); } }
        else normal(socket, request);
      };
      const peer = await connect({ maxPending: mode === "success" ? 2 : 1 }), heldView = await peer.world(1n), raw = latest;
      const originalCodec = heldView.codec, controller = new AbortController(), subtle = crypto.subtle;
      const descriptor = Object.getOwnPropertyDescriptor(subtle, "digest"), digest = subtle.digest;
      let enter, release, completed, count = 0;
      const entered = new Promise(resolve => { enter = resolve; }), gate = new Promise(resolve => { release = resolve; });
      const verified = new Promise(resolve => { completed = resolve; });
      Object.defineProperty(subtle, "digest", { configurable: true, value: async function (...args) {
        enter(); await gate; const result = await Reflect.apply(digest, this, args);
        if (++count === rows.length) completed(); return result;
      } });
      try {
        const waiting = heldView.refreshSchemas({ timeoutMs: mode === "timeout" ? 10 : 10000, signal: controller.signal });
        const expected = mode === "success" ? waiting : rejects(() => waiting,
          mode === "timeout" ? sdk.TimeoutError : mode === "cancel" ? sdk.CancelledError : mode === "close" ? sdk.ClosedError : sdk.ProtocolError);
        const request = raw.frames.at(-1); raw.reply(request, rows); await entered;
        if (mode === "success") check((await heldView.createEntity()).id === 9n, "verification must not block socket reading");
        else if (mode === "cancel") controller.abort();
        else if (mode === "close") peer.close();
        else if (mode === "duplicate") raw.reply(request, rows);
        if (mode !== "success") await expected;
        if (mode === "cancel" || mode === "timeout") await rejects(() => heldView.createEntity(), sdk.BusyError);
        check(heldView.codec === originalCodec, "unverified data must not replace the current view");
        release(); await verified; await new Promise(resolve => setTimeout(resolve, 0));
        if (mode === "success") { await expected; check(heldView.codec !== originalCodec); }
        else check(heldView.codec === originalCodec, "abandoned or closed verification must not publish");
        if (mode === "cancel" || mode === "timeout") check((await heldView.createEntity()).id === 9n && !peer.closed);
      } finally {
        release(); if (descriptor) Object.defineProperty(subtle, "digest", descriptor); else delete subtle.digest;
      }
    }
    {
      const Counter = adapters.generated.test_sdk_v1_0_0.counter.Value, Copy = adapters.clone.test_sdk_v1_0_0.counter.Value;
      const Stale = adapters.stale.test_sdk_v1_0_0.counter.Value, Named = adapters.generated.test_sdk_v1_0_0.values.Count;
      handler = (socket, request) => request[4] === 6n ? socket.reply(request, [[], new Uint8Array([1])]) : normal(socket, request);
      const peer = await connect(), view = await peer.world(1n), raw = latest;
      check((await Counter.get(view, view.entity(1n))).value === null);
      const before = raw.frames.length;
      class Pretender extends sdk.ComponentBinding {
        static TYPE_ID = Counter.TYPE_ID;
        static PACKAGE_FINGERPRINT = Counter.PACKAGE_FINGERPRINT;
        static _bindings = Counter._bindings;
      }
      let called = false;
      const fake = { TYPE_ID: Counter.TYPE_ID, decode() { called = true; throw Error("must not run"); } };
      for (const action of [
        () => Stale.get(view, view.entity(1n)), () => Stale.remove(view, view.entity(1n)), () => Stale.query(view),
        () => new Stale({ value: 1 }).set(view, view.entity(1n)),
        () => view.query({ filter: { entities: [] }, project: [Stale] }),
        () => view.getComponent(view.entity(1n), Named), () => view.getComponent(view.entity(1n), Pretender),
        () => view.query({ project: [fake] }), () => view.setComponent(view.entity(1n), Counter, new Copy({ value: 1n })),
      ]) await rejects(action, sdk.ValueError);
      check(raw.frames.length === before && !called, "adapter validation must precede I/O, including absent reads/removals/queries");

      handler = (socket, request) => { if (request[4] !== 9n) normal(socket, request); };
      const projected = await connect(), projectedWorld = await projected.world(1n), projectedRaw = latest;
      const project = [Counter, Copy, Counter.TYPE_ID];
      const waiting = projectedWorld.query({ project }), request = projectedRaw.frames.at(-1), metadata = cbor.decode(request[5])[1];
      project.length = 0;
      projectedRaw.reply(request, [metadata, [[1n, [[cbor.encode([7n])], [cbor.encode([8n])], []]]]]);
      const cells = (await waiting).rows[0].components;
      check(cells[0] instanceof Counter && cells[0].value === 7n && cells[1] instanceof Copy && cells[1].value === 8n && cells[2] === null);
      for (const corrupt of [body => [[], body[1]], body => [body[0], [[1n, [[cbor.encode(["invalid u64"])]]]]]]) {
        handler = (socket, request) => { if (request[4] !== 9n) normal(socket, request); };
        const bad = await connect(), badWorld = await bad.world(1n), socket = latest;
        const pending = badWorld.query({ project: [Counter] }), request = socket.frames.at(-1);
        socket.reply(request, corrupt([cbor.decode(request[5])[1], [[1n, [[cbor.encode([7n])]]]]]));
        await rejects(() => pending, sdk.ProtocolError); check(bad.closed);
      }
      // Refresh must not broaden reference decoding for a generated column already in flight.
      let loaded = false;
      handler = (socket, request) => {
        if (request[4] === 2n) { socket.reply(request, loaded ? rows : reduced); loaded = true; }
        else if (request[4] !== 9n) normal(socket, request);
      };
      const isolated = await connect(), isolatedWorld = await isolated.world(1n), isolatedRaw = latest;
      const Wiring = adapters.generated.demo_device_v1_0_0.wiring.Value;
      const pending = isolatedWorld.query({ project: [Wiring] }), context = isolatedRaw.frames.at(-1);
      await isolatedWorld.refreshSchemas();
      isolatedRaw.reply(context, [cbor.decode(context[5])[1], [[1n, [[wiring]]]]]);
      await rejects(() => pending, sdk.ProtocolError); check(isolated.closed);
    }
    {
      const concrete = "test:typescript-execution@1.0.0/node-worker";
      handler = (socket, request) => {
        if (request[4] === 20n) socket.reply(request, [cbor.encode(42n)]);
        else normal(socket, request);
      };
      const client = await connect(), view = await client.world(1n), raw = latest;
      check(await view.callable(concrete).call("read") === 42n);
      const body = cbor.decode(raw.frames.at(-1)[5]);
      check(body[0] === 1n && body[1].length === 0 && body[3] === view.schemas.fingerprint(concrete) && body[6] === 30000n);
      const before = raw.frames.length;
      for (const action of [
        () => view.callable(concrete).call("read", [], { deadlineMs: 0 }),
        () => view.callable(concrete).call("read", [], { deadlineMs: 0x100000000 }),
        () => view.callable(concrete).call("sum", [1, 2n]),
        () => view.callable("test:sdk@1.0.0/worker").call("input", [[]]),
        () => view.callable("test:sdk@1.0.0/worker").call("output"),
      ]) await rejects(action, sdk.ValueError);
      check(raw.frames.length === before);
      for (const response of [[], [cbor.encode(1n), cbor.encode(2n)], [cbor.encode("wrong u64")]]) {
        handler = (socket, request) => request[4] === 20n ? socket.reply(request, response) : normal(socket, request);
        const peer = await connect(), view = await peer.world(1n);
        await rejects(() => view.callable(concrete).call("read"), sdk.ProtocolError); check(peer.closed);
      }
      for (const mode of ["abort", "timeout"]) {
        handler = (socket, request) => {
          if (request[4] === 21n) socket.reply(request, true);
          else if (request[4] !== 20n) normal(socket, request);
        };
        const peer = await connect({ maxPending: 1 }), view = await peer.world(1n), raw = latest, controller = new AbortController();
        const call = view.callable(concrete).call("wait", [], { signal: controller.signal, timeoutMs: mode === "timeout" ? 10 : 10000 });
        const invocation = raw.frames.at(-1); if (mode === "abort") controller.abort();
        await rejects(() => call, mode === "abort" ? sdk.CancelledError : sdk.TimeoutError);
        const cancel = raw.frames.find(frame => frame[4] === 21n);
        check(cancel && cbor.decode(cancel[5])[0] === invocation[2], "cancellation uses reserved admission and exact call identity");
        check(raw.frames.filter(frame => frame[4] === 20n).length === 1, "invocation must never replay");
        raw.reply(invocation, ["cancelled", "cancelled"], 2n);
        check((await view.createEntity()).id === 9n && !peer.closed);
      }
    }
    {
      handler = (socket, request) => { if (request[4] !== 20n && request[4] !== 21n) normal(socket, request); };
      const peer = await connect({ maxPending: 9 }), view = await peer.world(1n), raw = latest;
      const controllers = Array.from({ length: 9 }, () => new AbortController());
      const outcomes = controllers.map(controller => rejects(() => view.callable("test:typescript-execution@1.0.0/node-worker")
        .call("wait", [], { signal: controller.signal }), sdk.FrameworkError));
      for (const controller of controllers) controller.abort(); await Promise.all(outcomes); await Promise.resolve();
      check(peer.closed && raw.frames.filter(frame => frame[4] === 21n).length === 8, "control overflow fails closed within its reserved bound");
    }
    const sharedChecks = checks;
    if (adapters.native) {
      const native = adapters.native, concrete = "test:typescript-world@1.0.0/owned";
      const nativeHandler = (socket, frame) => {
        if (frame[1] !== 0n) return;
        if (frame[4] === 0n) { const grant = hello(); grant[1] = new Uint8Array([0, 1, 3]); socket.reply(frame, grant); }
        else if (frame[4] === 34n || frame[4] === 15n) socket.reply(frame, [0n, 0n]);
        else if (frame[4] === 17n) socket.reply(frame, []);
        else normal(socket, frame);
      };
      const dispatch = (socket, view, id = 1n, changes = {}) => {
        const body = [1n, [], concrete, view.schemas.fingerprint(concrete), "read", cbor.encode([]), 1000n];
        for (const [index, value] of Object.entries(changes)) body[index] = value;
        socket.message(cbor.encode([1n, 0n, id, [1n], 22n, cbor.encode(body)]).buffer);
      };
      const settled = async predicate => {
        for (let i = 0; i < 1000; i++) { if (predicate()) return; await new Promise(resolve => setTimeout(resolve, 1)); }
        throw Error("native mock dispatch did not settle");
      };
      for (const mode of ["ok", "exception", "value", "cancel", "nested"]) {
        handler = nativeHandler;
        const peer = await connect({ capabilities: [0, 1, 3] }), view = await peer.world(1n), raw = latest;
        let context;
        const reg = await native.register(view, concrete, async ctx => {
          context = ctx;
          if (mode === "exception") throw Error("fixture-secret");
          if (mode === "value") return "wrong u64";
          if (mode === "nested") return (await ctx.world.createEntity()).id;
          if (mode === "cancel") await new Promise(resolve => ctx.signal.addEventListener("abort", resolve, { once: true }));
          return 42n;
        });
        check(raw.frames.at(-1)[4] === 34n, "registration must use checked fingerprints");
        dispatch(raw, view); await settled(() => context !== undefined);
        if (mode === "cancel") raw.message(cbor.encode([1n, 3n, 0n, [1n], 101n, cbor.encode([1n, "test_cancel"])]).buffer);
        await settled(() => raw.frames.some(frame => frame[1] !== 0n && frame[4] === 22n));
        const reply = raw.frames.find(frame => frame[1] !== 0n && frame[4] === 22n), body = cbor.decode(reply[5]);
        if (mode === "exception" || mode === "value") check(reply[1] === 2n && body[0] === "implementation_error" && !body[1].includes("fixture-secret"));
        else check(reply[1] === 1n && cbor.decode(body[0]) === (mode === "nested" ? 9n : 42n));
        check(context.world === view && context.codec.scope === view.scope && context.entity === undefined);
        if (mode === "cancel") check(context.signal.aborted && context.signal.reason === "test_cancel");
        await Promise.all([reg.unregister(), reg.unregister()]); check(!reg.active);
        check(raw.frames.filter(frame => frame[4] === 15n).length === 1, "concurrent unregister calls coalesce");
        await rejects(() => native.register(view, concrete, () => 1n), sdk.ValueError);
      }
      for (const fault of ["id", "world", "fingerprint", "target", "entity", "deadline", "future-cancel", "cancel-world", "overflow"]) {
        handler = nativeHandler;
        const peer = await connect({ capabilities: [0, 1, 3] }), view = await peer.world(1n), raw = latest;
        await native.register(view, concrete, async ctx => await new Promise(resolve => ctx.signal.addEventListener("abort", () => resolve(0n), { once: true })));
        if (fault === "world") raw.message(cbor.encode([1n, 0n, 1n, [2n], 22n, cbor.encode([1n, [], concrete, view.schemas.fingerprint(concrete), "read", cbor.encode([]), 1000n])]).buffer);
        else if (fault === "future-cancel") raw.message(cbor.encode([1n, 3n, 0n, [1n], 101n, cbor.encode([1n, "bad"])]).buffer);
        else if (fault === "cancel-world") {
          dispatch(raw, view); raw.message(cbor.encode([1n, 3n, 0n, [2n], 101n, cbor.encode([1n, "bad"])]).buffer);
        } else if (fault === "overflow") for (let i = 1n; i <= 33n; i++) dispatch(raw, view, i);
        else dispatch(raw, view, fault === "id" ? 0n : 1n,
          fault === "fingerprint" ? { 3: "sha256:wrong" } : fault === "target" ? { 0: 2n }
            : fault === "entity" ? { 1: [1n] } : { 6: 0n });
        check(peer.closed && raw.readyState === 3, fault);
      }
      handler = (socket, frame) => frame[4] === 34n ? socket.reply(frame, []) : nativeHandler(socket, frame);
      const peer = await connect({ capabilities: [0, 1, 3] }), view = await peer.world(1n);
      await rejects(() => native.register(view, concrete, () => 1n), sdk.ProtocolError); check(peer.closed);
      handler = (socket, request) => { if (request[4] !== 34n) nativeHandler(socket, request); };
      const uncertain = await connect({ capabilities: [0, 1, 3] }), uncertainWorld = await uncertain.world(1n);
      await rejects(() => native.register(uncertainWorld, concrete, () => 1n, { timeoutMs: 10 }), sdk.TimeoutError);
      check(uncertain.closed, "uncertain registration ownership requires deterministic disconnect cleanup");
      handler = nativeHandler;
      const bounded = await connect({ capabilities: [0, 1, 3] }), boundedWorld = await bounded.world(1n), socket = latest;
      const aborted = new AbortController(); aborted.abort();
      await rejects(() => native.register(boundedWorld, concrete, () => 1n, { signal: aborted.signal }), sdk.CancelledError); check(!bounded.closed);
      const byteType = "test:typescript-execution@1.0.0/byte-worker";
      await native.register(boundedWorld, byteType, () => new Uint8Array(1048560));
      socket.message(cbor.encode([1n, 0n, 1n, [1n], 22n,
        cbor.encode([1n, [], byteType, boundedWorld.schemas.fingerprint(byteType), "echo", cbor.encode([new Uint8Array()]), 1000n])]).buffer);
      await settled(() => socket.frames.some(frame => frame[4] === 22n && frame[1] !== 0n));
      check(socket.frames.at(-1)[1] === 2n && !bounded.closed, "oversized inline completion fails the call without dropping execution ownership");
    }
    return { checks: sharedChecks, nativeChecks: checks - sharedChecks };
  } finally { for (const client of clients) client.close(); globalThis.WebSocket = nativeSocket; }
}
