// Real HTTP/WebSocket roundtrips against independent native owners.
export async function runTransfers(sdk, generated, url, token, handle) {
  let checks = 0;
  const check = (v, message = "HTTP transfer assertion failed") => { checks++; if (!v) throw Error(message); };
  const rejects = async (action, type, code) => {
    try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); if (code) check(error.code === code); return; } throw Error(`expected ${type.name}`);
  };
  const schema = generated.test_typescript_transfers_v1_0_0, clients = [], original = globalThis.fetch, requests = [];
  globalThis.fetch = (url, options) => { if (new URL(url).pathname.startsWith("/v1/transfers/")) requests.push(options.method); return original(url, options); };
  try {
    const client = await sdk.Client.connect(url, token, { capabilities: [0, 4, 5] }); clients.push(client);
    const world = await client.world(handle); await world.lifecycle(sdk.LifecycleAction.Start);
    const deadline = performance.now() + 5000;
    while (!(await world.instances()).reports.every(r => r.status === sdk.PluginState.Ready)) {
      if (performance.now() > deadline) throw Error("HTTP owner not ready"); await new Promise(resolve => setTimeout(resolve, 10));
    }
    const fixture = new schema.fixture_worker.Client(world), node = new schema.node_worker.Client(world);
    const same = (left, right) => left instanceof Uint8Array && left.length === right.length && left.every((v, i) => v === right[i]);
    const small = Uint8Array.of(0, 127, 255), large = Uint8Array.from({ length: 2 * 1024 * 1024 }, (_, i) => i % 251);
    for (const owner of [fixture, node]) check(same(await owner.echo(small), small));
    check(requests.length === 0, "small invocation bodies must remain inline");
    for (const owner of [fixture, node]) {
      check(same(await owner.echo(large), large));
      check(same(await owner.relay(large), large));
      check(same(await owner.large(), large));
      const packet = new schema.packet.Packet({ data: large, count: (1n << 64n) - 1n, owner: world.entity(1n) });
      const result = await owner.nominal(packet);
      check(result instanceof schema.packet.Packet && result.count === packet.count && result.owner.scope === world.scope && same(result.data, large));
    }
    check(same(await world.callable(schema.node_worker.TYPE_ID).call("echo", [large]), large));
    check(requests.includes("PUT") && requests.includes("GET"));
    const pending = node.echo(large); await world.lifecycle(); check(same(await pending, large), "controls progress during HTTP work");
    for (const owner of [fixture, node]) {
      const controller = new AbortController(), call = owner.wait(large, { signal: controller.signal });
      setTimeout(() => controller.abort(), 50); await rejects(() => call, sdk.CancelledError);
      await rejects(() => owner.wait(large, { deadlineMs: 100, timeoutMs: 2000 }), sdk.RemoteError, "deadline_exceeded");
      check(same(await owner.echo(small), small));
    }
    const legacy = await sdk.Client.connect(url, token, { capabilities: [0, 5], httpTransfers: false }); clients.push(legacy);
    const old = await legacy.world(handle), legacyRust = new schema.fixture_worker.Client(old);
    check(same(await legacyRust.echo(small), small));
    await rejects(() => legacyRust.echo(large), sdk.ValueError);
    await rejects(() => legacyRust.large(), sdk.RemoteError, "result_limit");
    const oldOwner = new schema.legacy_worker.Client(world);
    check(same(await oldOwner.echo(small), small));
    await rejects(() => oldOwner.echo(large), sdk.RemoteError, "message_limit");
    await rejects(() => oldOwner.large(), sdk.RemoteError, "implementation_error");
    const streamed = new schema.stream_worker.Client(world).bridge(large), scope = await streamed.streams();
    const receiver = await scope.receiver(await streamed.result);
    check((await receiver.next()).value === BigInt(large.length));
    check((await receiver.next()).done && await scope.ended() === "completed");
    check(!client.closed && !legacy.closed);
    return { checks };
  } finally { globalThis.fetch = original; clients.forEach(c => c.close()); }
}
export async function startTransferOwner(sdk, native, generated, url, token, handle) {
  const schema = generated.test_typescript_transfers_v1_0_0, clients = [], worlds = [], watchers = [], tasks = [];
  for (const http of [true, false]) {
    const client = await sdk.Client.connect(url, token, { capabilities: [0, 1, 3, 4, 5], httpTransfers: http }); clients.push(client);
    const world = await client.world(handle); worlds.push(world); const contract = http ? schema.node_worker : schema.legacy_worker;
    await world.declareService(contract.TYPE_ID);
    await native.register(world, contract.CONTRACT, {
      echo: (_context, value) => value, nominal: (_context, value) => value,
      relay: (context, value) => new schema.fixture_worker.Client(context.world).echo(value),
      large: () => Uint8Array.from({ length: 2 * 1024 * 1024 }, (_, i) => i % 251),
      wait: async context => { await new Promise(resolve => {
        if (context.signal.aborted) resolve(); else context.signal.addEventListener("abort", resolve, { once: true });
      }); throw Error("cancelled"); },
    });
    if (http) {
      await world.declareService(schema.stream_worker.TYPE_ID);
      await native.registerStreaming(world, schema.stream_worker.CONTRACT, {
        bridge: (context, data) => {
          const result = new sdk.Stream(1n);
          const producing = (async () => {
            const sender = await context.streams.sender(result); await sender.send(BigInt(data.length)); await sender.close();
          })();
          void producing.catch(() => {}); tasks.push(producing); return result;
        },
      });
    }
    const watcher = world.observeLifecycle(); watchers.push(watcher);
    const task = (async () => { for await (const status of watcher) if (status.state === sdk.WorldState.Running && !client.closed) {
      try { await native.ready(world); } catch (error) { if (!client.closed && !(error instanceof sdk.RemoteError && error.code === "stale_lifecycle")) throw error; }
    } })();
    void task.catch(() => {}); tasks.push(task); await native.ready(world);
  }
  return { async close() { await Promise.all(watchers.map(w => w.close())); await worlds[0].lifecycle(sdk.LifecycleAction.Stop); clients.forEach(c => c.close()); await Promise.all(tasks); } };
}
