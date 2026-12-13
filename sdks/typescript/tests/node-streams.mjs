const PREFIX = "test:typescript-streams@1.0.0/", CONCRETE = PREFIX + "node-worker";
export async function startStreamOwner(sdk, native, url, token, handle) {
  const owners = [], tasks = new Set(), failures = [], state = { progress: 0n, signals: [], behaviours: 0 };
  let current;
  const detached = (context, work) => {
    const task = work().catch(error => { if (!context.signal.aborted && context.streams.reason === undefined) failures.push(String(error)); });
    tasks.add(task); void task.finally(() => tasks.delete(task));
  };
  const implementation = async (context, method, args) => {
    if (context.concrete === PREFIX + "device") {
      if (!context.entity || context.entity.scope !== context.world.scope) throw Error("behaviour entity context missing");
      state.behaviours++;
    }
    if (method === "progress") { if (context.streams !== undefined) throw Error("ordinary method received a stream scope"); return state.progress; }
    const scope = context.streams; if (!scope) throw Error("stream method missing callee scope");
    context.signal.addEventListener("abort", () => state.signals.push(String(context.signal.reason)), { once: true });
    if (method === "empty") return null;
    if (method === "input" || method === "nested-input") {
      let sum = 0n;
      for await (const value of await scope.receiver(args[0])) {
        if (method === "nested-input") for await (const n of await scope.receiver(value)) sum += n;
        else sum += value;
      }
      return sum;
    }
    state.progress = 0n;
    detached(context, async () => {
      const sender = await scope.sender(1n);
      if (method === "output" || method === "failure") {
        for (let n = 0n; n < (method === "failure" ? 1n : 32n); n++) { await sender.send(method === "failure" ? 42n : n); state.progress++; }
        if (method === "failure") await sender.fail("fixture_failed"); else await sender.close();
      } else if (method === "duplex" || method === "relay") {
        for await (const n of await scope.receiver(args[0])) await sender.send(method === "relay" ? n : n * 2n);
        await sender.close();
      } else if (method === "nested-output") {
        await sender.send(2n); await sender.close(); const child = await scope.sender(2n); await child.send(99n); await child.close();
      } else if (method === "nested" || method === "self") {
        const inner = context.world.callable(method === "self" ? CONCRETE : PREFIX + "worker").start("duplex", [1n]);
        const nested = await inner.streams(), send = await nested.sender(1n); await inner.result;
        const producing = (async () => { for await (const value of await scope.receiver(args[0])) await send.send(value); await send.close(); })();
        void producing.catch(() => {});
        try { for await (const n of await nested.receiver(1n)) await sender.send(n + 1n); await producing; await sender.close(); }
        finally { await inner.cancel(); await Promise.allSettled([producing]); }
      } else throw Error("unsupported stream fixture method");
    });
    return 1n;
  };
  const connect = async () => {
    const client = await sdk.Client.connect(url, token, { capabilities: [0, 1, 3, 4, 5] }), world = await client.world(handle);
    await world.declareService(CONCRETE);
    const registration = await native.registerStreaming(world, CONCRETE, implementation);
    const entity = await world.createEntity(); await world.attachBehaviour(entity, PREFIX + "device");
    const behaviour = await native.registerStreaming(world, PREFIX + "device", implementation);
    const watcher = world.observeLifecycle(), owner = { client, world, registration, behaviour, entity, watcher };
    owners.push(owner);
    const watch = (async () => {
      // An execution participant can retain lifecycle reporting after unregistering,
      // while its original admitted work/session remains alive.
      for await (const status of watcher) if (status.state === sdk.WorldState.Running && !client.closed) {
        try { await native.ready(world); } catch (error) { if (!client.closed && !(error instanceof sdk.RemoteError && error.code === "stale_lifecycle")) failures.push(String(error)); }
      }
    })();
    void watch.catch(error => { if (!client.closed) failures.push(String(error)); });
    await native.ready(world); return owner;
  };
  current = await connect();
  return {
    state, failures,
    get entityId() { return current.entity.id; },
    async control(action) {
      if (action === "stream-unregister") { await current.registration.unregister(); await current.behaviour.unregister(); }
      else if (action === "stream-register") current = await connect();
      else throw Error("unknown Node stream control");
    },
    async start() {
      await current.world.lifecycle(sdk.LifecycleAction.Start); const deadline = performance.now() + 5000;
      while (!(await current.world.instances()).reports.every(r => r.status === sdk.PluginState.Ready)) {
        if (performance.now() > deadline) throw Error("stream owner readiness timed out"); await new Promise(resolve => setTimeout(resolve, 10));
      }
    },
    async close() {
      for (const owner of owners) { await owner.watcher.close(); owner.client.close(); }
      await Promise.allSettled([...tasks]);
    },
  };
}
export async function runNodeStreamExtra(sdk, owner, url, token, handle) {
  let checks = 0;
  const check = (v, message = "Node stream owner assertion failed") => { checks++; if (!v) throw Error(message); };
  await owner.start(); const client = await sdk.Client.connect(url, token, { capabilities: [0, 5] });
  try {
    const world = await client.world(handle), target = world.callable(CONCRETE);
    for (const method of ["nested", "self"]) {
      const call = target.start(method, [1n]), scope = await call.streams(); await call.result;
      const sender = await scope.sender(1n), receiver = await scope.receiver(1n);
      const producing = (async () => { for (let n = 0n; n < 6n; n++) await sender.send(n); await sender.close(); })();
      let total = 0n; for await (const n of receiver) total += n;
      await producing; check(total === 36n && await scope.ended() === "completed", `${method} duplex must preserve each producer role`);
    }
    const behaviour = world.callable(PREFIX + "device", world.entity(owner.entityId));
    const call = behaviour.start("input", [1n]), scope = await call.streams(), sender = await scope.sender(1n);
    await sender.send(19n); await sender.close();
    check(await call.result === 19n && await scope.ended() === "completed" && owner.state.behaviours > 0);
    check(owner.state.signals.length > 0, "callee cancellation signals remain live after handler return");
    check(owner.failures.length === 0, owner.failures.join("; ")); return { checks };
  } finally { client.close(); }
}
