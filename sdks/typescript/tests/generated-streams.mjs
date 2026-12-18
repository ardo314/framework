// Fresh generated clients against fixture and Node implementations.
export async function runGeneratedStreams(sdk, generated, clone, url, token, handle, node = false) {
  let checks = 0;
  const check = (v, message = "generated stream assertion failed") => { checks++; if (!v) throw Error(message); };
  const rejects = async action => { try { await action(); } catch (error) { check(error instanceof sdk.ValueError, String(error)); return; } throw Error("expected ValueError"); };
  const schema = generated.test_typescript_streams_v1_0_0;
  const client = await sdk.Client.connect(url, token, { capabilities: [0, 4, 5] });
  try {
    const world = await client.world(handle);
    await world.lifecycle(sdk.LifecycleAction.Start);
    const deadline = performance.now() + 5000;
    while (!(await world.instances()).reports.every(r => r.status === sdk.PluginState.Ready)) {
      if (performance.now() > deadline) throw Error("generated stream owner not ready"); await new Promise(resolve => setTimeout(resolve, 10));
    }
    const target = new (node ? schema.node_worker.Client : schema.worker.Client)(world);
    let call = target.input(new sdk.Stream(1n)), scope = await call.streams();
    const sender = await scope.sender(new sdk.Stream(1n));
    await rejects(() => sender.send("wrong"));
    await sender.send(8n); await sender.send(13n); await sender.close();
    check(await call.result === 21n && await scope.ended() === "completed");
    call = target.output(); scope = await call.streams(); const result = await call.result;
    check(result instanceof sdk.Stream && result.id === 1n);
    let total = 0n; for await (const value of await scope.receiver(result)) total += value;
    check(total === 496n && await scope.ended() === "completed");
    call = target.nestedOutput(); scope = await call.streams();
    const outer = await scope.receiver(await call.result), child = (await outer.next()).value;
    check(child instanceof sdk.Stream && child.id === 2n); check((await outer.next()).done);
    const nested = await scope.receiver(child); check((await nested.next()).value === 99n);
    check((await nested.next()).done && await scope.ended() === "completed");
    call = target.nestedInput(new sdk.Stream(1n)); scope = await call.streams();
    const input = await scope.sender(new sdk.Stream(1n)); await input.send(new sdk.Stream(2n)); await input.close();
    const childInput = await scope.sender(new sdk.Stream(2n)); await childInput.send(99n); await childInput.close();
    check(await call.result === 99n && await scope.ended() === "completed");
    call = target.relay(new sdk.Stream(1n)); scope = await call.streams();
    const send = await scope.sender(new sdk.Stream(1n)), receive = await scope.receiver(await call.result);
    const owner = world.entity(1n), value = new schema.reading.Reading({ value: (1n << 64n) - 1n, owner });
    await rejects(() => send.send(new clone.test_typescript_streams_v1_0_0.reading.Reading({ value: 1n, owner })));
    await rejects(() => send.send(new schema.reading.Reading({ value: 1n, owner: new sdk.Entity(new sdk.Scope(handle), 1n) })));
    await rejects(() => send.send(new sdk.Named(schema.reading.Reading.TYPE_ID, { value: 1n, owner })));
    await send.send(value); await send.close(); const reading = (await receive.next()).value;
    check(reading instanceof schema.reading.Reading && reading.value === value.value && reading.owner.scope === world.scope);
    check((await receive.next()).done && await scope.ended() === "completed");
    call = target.empty(); scope = await call.streams(); check(await call.result === null && await scope.ended() === "completed");
    call = target.output(); scope = await call.streams(); const receiver = await scope.receiver(await call.result);
    for await (const value of receiver) { check(value === 0n); break; }
    check((await scope.ended()) !== "completed");
    await rejects(() => target.input(1n));
    check(await target.progress() >= 0n);
    if (node) {
      const values = generated.test_typescript_stream_values_v1_0_0, linked = new schema.generated_worker.Client(world);
      const empty = linked.echo(new values.packet.Packet({ channels: [] })), emptyScope = await empty.streams();
      check((await empty.result) instanceof values.packet.Packet && await emptyScope.ended() === "completed");
      const first = new values.channel.Channel({ value: new sdk.Stream(1n) }), second = new values.channel.Channel({ value: new sdk.Stream(2n) });
      const packet = new values.packet.Packet({ channels: [[new sdk.Some(first), new sdk.Result(true, new values.selection.Selection({ value: { case: "active", value: second } }))]] });
      await rejects(() => packet.encode(world.codec)); await rejects(() => packet.toDynamic());
      const call = linked.echo(packet), scope = await call.streams(), result = await call.result;
      check(result instanceof values.packet.Packet && result.channels[0][0].value instanceof values.channel.Channel);
      check(result.channels[0][1].value instanceof values.selection.Selection);
      const returned = [result.channels[0][0].value.value, result.channels[0][1].value.value.value.value];
      for (const [index, input] of [first.value, second.value].entries()) {
        const sender = await scope.sender(input), receiver = await scope.receiver(returned[index]);
        await sender.send(new values.reading.Reading({ value: new values.count.Count({ value: 77n }), owner: world.entity(1n) })); await sender.close();
        const reading = (await receiver.next()).value;
        check(reading instanceof values.reading.Reading && reading.value instanceof values.count.Count && reading.value.value === 78n && reading.owner.scope === world.scope);
        check((await receiver.next()).done);
      }
      check(await scope.ended() === "completed");
    }
    return { checks };
  } finally { client.close(); }
}

// Stateless typed implementation: scopes and nominal values reach application code directly.
export function generatedStreamImplementation(sdk, generated, state, detached) {
  const schema = generated.test_typescript_streams_v1_0_0;
  const consume = async (context, data) => {
    let total = 0n; for await (const value of await context.streams.receiver(data)) total += value; return total;
  };
  const output = (context, failure = false) => {
    const result = new sdk.Stream(1n); state.progress = 0n;
    detached(context, async () => {
      const sender = await context.streams.sender(result);
      for (let n = 0n; n < (failure ? 1n : 32n); n++) { await sender.send(failure ? 42n : n); state.progress++; }
      if (failure) await sender.fail("fixture_failed"); else await sender.close();
    }); return result;
  };
  const duplex = (context, data, nominal = false) => {
    const result = new sdk.Stream(1n);
    detached(context, async () => {
      const sender = await context.streams.sender(result);
      for await (const value of await context.streams.receiver(data)) {
        if (nominal && !(value instanceof schema.reading.Reading)) throw Error("callee nominal conversion missing");
        await sender.send(nominal ? new schema.reading.Reading({ value: value.value, owner: value.owner }) : value * 2n);
      }
      await sender.close();
    }); return result;
  };
  const nested = (context, data, self = false) => {
    const result = new sdk.Stream(1n);
    detached(context, async () => {
      const inner = new (self ? schema.node_worker.Client : schema.worker.Client)(context.world).duplex(new sdk.Stream(1n));
      const scope = await inner.streams(), send = await scope.sender(new sdk.Stream(1n));
      const producing = (async () => { for await (const value of await context.streams.receiver(data)) await send.send(value); await send.close(); })();
      void producing.catch(() => {});
      try {
        const sender = await context.streams.sender(result);
        for await (const value of await scope.receiver(await inner.result)) await sender.send(value + 1n);
        await producing; await sender.close();
      } finally { await inner.cancel(); await Promise.allSettled([producing]); }
    }); return result;
  };
  const implementation = {
    input: consume, output: context => output(context), failure: context => output(context, true),
    duplex: (context, data) => duplex(context, data), relay: (context, data) => duplex(context, data, true),
    progress: () => state.progress, empty: () => null,
    nestedInput: async (context, data) => {
      let total = 0n; for await (const stream of await context.streams.receiver(data)) total += await consume(context, stream); return total;
    },
    nestedOutput: context => {
      const outer = new sdk.Stream(1n), child = new sdk.Stream(2n);
      detached(context, async () => {
        const sender = await context.streams.sender(outer); await sender.send(child); await sender.close();
        const next = await context.streams.sender(child); await next.send(99n); await next.close();
      }); return outer;
    },
    nested: (context, data) => nested(context, data), self: (context, data) => nested(context, data, true),
  };
  return Object.fromEntries(Object.entries(implementation).map(([name, method]) => [name, (context, ...args) => {
    if (context.concrete === schema.device.TYPE_ID) {
      if (!context.entity || context.entity.scope !== context.world.scope) throw Error("generated behaviour context missing");
      state.behaviours++;
    }
    if (context.streams) context.signal.addEventListener("abort", () => state.signals.push(String(context.signal.reason)), { once: true });
    return method(context, ...args);
  }]));
}
