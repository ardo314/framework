import { EXEC, until, runInvocation } from "./execution.mjs";
export async function startNodePlugin(sdk, native, generated, url, token, handle) {
  const schema = generated.test_typescript_execution_v1_0_0;
  const client = await sdk.Client.connect(url, token, { capabilities: [0, 1, 3, 4, 5] });
  const world = await client.world(handle), registrations = [], state = { waitStarted: 0, aborted: [], hold: undefined };
  const implementation = {
    read: async context => context.entity ? (await context.world.getComponent(context.entity, "test:sdk@1.0.0/counter")).value.value : 41n,
    echo: (_context, value) => new schema.reading.Reading({ value: value.value + 1n, owner: value.owner }),
    alias: (_context, value) => value, sum: (_context, left, right) => left + right,
    domain: () => new sdk.Result(false, "node-domain"), fail: () => { throw new Error("fixture-secret must not cross the wire"); },
    unit: () => {}, nested: async context => await new schema.fixture_worker.Client(context.world).nested() + 1n,
    wait: async context => {
      state.waitStarted++;
      await new Promise(resolve => {
        if (context.signal.aborted) resolve(); else context.signal.addEventListener("abort", resolve, { once: true });
      });
      state.aborted.push(context.signal.reason); return 0n;
    },
    hold: () => new Promise(resolve => { state.hold = resolve; }),
  };
  try {
    await world.declareService(EXEC + "node-worker"); await world.declareService(EXEC + "nested-worker");
    registrations.push(await native.register(world, schema.node_worker.CONTRACT, implementation));
    registrations.push(await native.register(world, schema.node_device.CONTRACT, implementation));
    registrations.push(await native.register(world, schema.nested_worker.CONTRACT, { read: () => 84n }));
    await world.lifecycle(sdk.LifecycleAction.Start); await native.ready(world);
    await until(async () => (await world.instances()).reports.every(r => r.status === sdk.PluginState.Ready));
    return { client, world, registrations, implementation, state,
      async close() { client.close(); },
    };
  } catch (error) { client.close(); throw error; }
}
export async function runNativeExecution(sdk, native, generated, clone, stale, url, token) {
  let checks = 0;
  const check = (v, message = "native execution assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type, code) => {
    try { await action(); } catch (error) {
      check(error instanceof type, `expected ${type.name}, got ${error}`);
      if (code) check(error.code === code, `expected ${code}, got ${error.code}`); return;
    }
    throw new Error(`expected ${type.name}`);
  };
  const schema = generated.test_typescript_execution_v1_0_0;
  const plugin = await startNodePlugin(sdk, native, generated, url, token, 1n), clients = [];
  try {
    const { world, state, registrations } = plugin;
    check(registrations.every(r => r.active && r.status.scope === world.scope));
    const invocation = await runInvocation(sdk, generated, url, token, 1n); checks += invocation.checks;
    const caller = new schema.node_worker.Client(world);
    const originalRead = plugin.implementation.read; plugin.implementation.read = () => 123n;
    check(await caller.read() === 41n, "registration snapshots method functions"); plugin.implementation.read = originalRead;
    await native.reportLifecycle(world, await world.lifecycle(), sdk.PluginState.Failed, "fixture diagnostic");
    await rejects(() => caller.read(), sdk.RemoteError, "plugin_not_ready");
    check((await world.instances()).reports.some(r => r.status === sdk.PluginState.Failed && r.message === "fixture diagnostic"));
    await native.ready(world);
    const device = await world.createEntity(); await world.attachBehaviour(device, EXEC + "node-device");
    await world.setComponent(device, "test:sdk@1.0.0/counter", { value: 7n });
    check(await new schema.node_device.Client(world, device).read() === 7n);
    await rejects(() => world.deleteEntity(device), sdk.RemoteError, "in_use");
    await registrations[1].unregister();
    await world.deleteEntity(device);
    const before = state.waitStarted, controller = new AbortController();
    const wait = caller.wait({ signal: controller.signal });
    await until(() => state.waitStarted > before); controller.abort(); await rejects(() => wait, sdk.CancelledError);
    await until(() => state.aborted.length >= 1); check(typeof state.aborted.at(-1) === "string");
    const hold = caller.hold(); await until(() => typeof state.hold === "function");
    await world.lifecycle(sdk.LifecycleAction.Pause);
    await rejects(() => caller.read(), sdk.RemoteError, "world_inactive");
    state.hold(77n); check(await hold === 77n, "pause permits admitted work");
    await world.lifecycle(sdk.LifecycleAction.Start); await native.ready(world);
    await until(async () => (await world.instances()).reports.every(r => r.status === sdk.PluginState.Ready));
    const status = await world.lifecycle(); await world.lifecycle(sdk.LifecycleAction.Pause);
    await rejects(() => native.reportLifecycle(world, status, sdk.PluginState.Ready), sdk.RemoteError, "stale_lifecycle");
    await world.lifecycle(sdk.LifecycleAction.Start); await native.ready(world);
    await until(async () => (await world.instances()).reports.every(r => r.status === sdk.PluginState.Ready));
    const oldHold = caller.hold(); state.hold = undefined; await until(() => typeof state.hold === "function");
    await registrations[0].unregister(); check(!registrations[0].active);
    await rejects(() => native.register(world, schema.node_worker.CONTRACT, plugin.implementation), sdk.ValueError);
    const replacement = await sdk.Client.connect(url, token, { capabilities: [0, 1, 3, 5] }); clients.push(replacement);
    const replacementWorld = await replacement.world(1n);
    const next = await native.register(replacementWorld, schema.node_worker.CONTRACT, { ...plugin.implementation, read: () => 99n });
    await native.ready(replacementWorld); check(await caller.read() === 99n);
    state.hold(88n); check(await oldHold === 88n, "unregistration/replacement must retain original dispatch ownership");
    await rejects(() => native.register(world, clone.test_typescript_execution_v1_0_0.node_worker.CONTRACT, plugin.implementation), sdk.ValueError);
    await rejects(() => native.register(world, stale.test_typescript_world_v1_0_0.owned.CONTRACT, { read: () => 1n }), sdk.ValueError);
    await rejects(() => native.register(world, generated.test_sdk_v1_0_0.worker.CONTRACT, {}), sdk.ValueError);
    await rejects(() => native.register(world, "test:sdk@1.0.0/worker", () => []), sdk.ValueError);
    const denied = await sdk.Client.connect(url, token, { capabilities: [0, 1] }); clients.push(denied);
    const deniedWorld = await denied.world(1n);
    await rejects(() => native.register(deniedWorld, schema.node_worker.CONTRACT, plugin.implementation), sdk.RemoteError, "forbidden");
    check(!denied.closed, "definite registration refusal must not poison the session");
    const limited = await sdk.Client.connect(url, token, { capabilities: [0, 1, 3, 5], maxPending: 1 }); clients.push(limited);
    const limitedWorld = await limited.world(1n); await limitedWorld.declareService(EXEC + "limited");
    const limitedReg = await native.register(limitedWorld, schema.limited.CONTRACT, { read: async context => (await context.world.createEntity()).id });
    await native.ready(limitedWorld);
    await rejects(() => new schema.limited.Client(limitedWorld).read({ deadlineMs: 1000, timeoutMs: 2000 }), sdk.RemoteError, "implementation_error");
    await limitedReg.unregister(); limited.close();
    await world.declareService(EXEC + "collisions");
    const collision = await native.register(world, schema.collisions.CONTRACT, { constructor2: (_c, value) => value, then3: () => 2n, then2: () => 3n });
    const colliding = new schema.collisions.Client(world);
    check(typeof colliding.then === "undefined" && await colliding.constructor2(4n) === 4n && await colliding.then3() === 2n && await colliding.then2() === 3n);
    await collision.unregister();
    await world.declareSystem(EXEC + "scheduler"); const system = await native.register(world, schema.scheduler.CONTRACT, {});
    check((await world.instances()).systems.some(s => s.typeId === EXEC + "scheduler" && s.availability === sdk.Availability.Available));
    await system.unregister(); await world.removeSystem(EXEC + "scheduler");
    const beforeStop = state.waitStarted, stopCall = caller.wait();
    const stopped = rejects(() => stopCall, sdk.RemoteError, "world_stopped");
    await until(() => state.waitStarted > beforeStop); await world.lifecycle(sdk.LifecycleAction.Stop);
    await stopped;
    await until(() => state.aborted.includes("world_stopped"));
    await world.lifecycle(sdk.LifecycleAction.Start); await native.ready(world); await native.ready(replacementWorld);
    await until(async () => (await world.instances()).reports.every(r => r.status === sdk.PluginState.Ready));
    const ephemeral = await sdk.Client.connect(url, token, { capabilities: [0, 5] }); clients.push(ephemeral);
    const ephemeralWorld = await ephemeral.world(1n), beforeDisconnect = state.waitStarted, beforeAbort = state.aborted.length;
    const disconnected = new schema.node_worker.Client(ephemeralWorld).wait(); await until(() => state.waitStarted > beforeDisconnect);
    ephemeral.close(); await rejects(() => disconnected, sdk.ClosedError); await until(() => state.aborted.length > beforeAbort);
    check(await caller.read() === 99n);
    const beforeCallee = state.waitStarted, calleeGone = caller.wait(); await until(() => state.waitStarted > beforeCallee);
    replacement.close(); await rejects(() => calleeGone, sdk.RemoteError, "callee_disconnected"); check(!next.active);
    await next.unregister();
    await world.lifecycle(sdk.LifecycleAction.Stop);
    const stop = new AbortController();
    const runner = native.servePlugin({ url, credential: token, world: 1n },
      [schema.node_worker.bind({ ...plugin.implementation, read: () => 55n })], stop.signal);
    try {
      await world.lifecycle(sdk.LifecycleAction.Start); await native.ready(world);
      await until(async () => (await world.instances()).services.some(s => s.typeId === EXEC + "node-worker" && s.availability === sdk.Availability.Available));
      await until(async () => { try { return await caller.read() === 55n; } catch (error) { if (error.code === "plugin_not_ready" || error.code === "implementation_unavailable") return false; throw error; } });
      checks++;
      await world.lifecycle(sdk.LifecycleAction.Stop);
      await world.lifecycle(sdk.LifecycleAction.Start); await native.ready(world);
      await until(async () => { try { return await caller.read() === 55n; } catch (error) { if (error.code === "plugin_not_ready" || error.code === "implementation_unavailable") return false; throw error; } });
      checks++;
    } finally { stop.abort(); await runner; }
    await world.lifecycle(sdk.LifecycleAction.Stop);
    return { checks };
  } finally { for (const client of clients) client.close(); await plugin.close(); }
}
