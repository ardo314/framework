// Dynamic Node/browser stream callers against independent Rust handlers.
export async function runStreams(sdk, url, token, handle, hostControl, concrete = "test:typescript-streams@1.0.0/worker") {
  let checks = 0;
  const check = (v, message = "stream runtime assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type) => { try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); return error; } throw new Error(`expected ${type.name}`); };
  const bounded = async promise => { let timer; try { return await Promise.race([promise, new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error("stream acceptance timed out")), 10000);
  })]); } finally { clearTimeout(timer); } };
  const client = await sdk.Client.connect(url, token, { capabilities: [0, 1, 4, 5], maxPending: 1 });
  let world;
  try {
    world = await client.world(handle); await world.lifecycle(sdk.LifecycleAction.Start);
    const ready = async () => {
      const deadline = performance.now() + 5000;
      while (!(await world.instances()).reports.every(r => r.status === sdk.PluginState.Ready)) {
        if (performance.now() > deadline) throw new Error(`implementation readiness timed out: ${JSON.stringify((await world.instances()).reports)}`); await new Promise(resolve => setTimeout(resolve, 10));
      }
    };
    await ready();
    const target = world.callable(concrete);
    await rejects(() => target.start("progress"), sdk.ValueError);
    await rejects(() => target.call("output"), sdk.ValueError);
    const empty = target.start("empty"), emptyScope = await bounded(empty.streams());
    check(await empty.result === null && await bounded(emptyScope.ended()) === "completed");
    let call = target.start("input", [1n]), scope = await bounded(call.streams());
    const input = await bounded(scope.sender(1n)); check(scope.world === world && input.id === 1n);
    await rejects(() => scope.sender(1n), sdk.ValueError);
    await rejects(() => input.send("wrong"), sdk.ValueError);
    await rejects(() => world.createEntity(), sdk.BusyError);
    for (let n = 1n; n <= 32n; n++) await bounded(input.send(n));
    await bounded(input.close()); check(await bounded(call.result) === 528n);
    check(await bounded(scope.ended()) === "completed");
    call = target.start("output"); scope = await bounded(call.streams());
    check(await bounded(call.result) === 1n);
    const output = await bounded(scope.receiver(1n));
    const progress = async expected => {
      const deadline = performance.now() + 5000;
      while (true) {
        const n = await target.call("progress"); if (n >= expected) return n;
        if (performance.now() > deadline) throw new Error("stream progress timed out"); await new Promise(resolve => setTimeout(resolve, 10));
      }
    };
    check(await progress(8n) === 8n, "a stalled consumer permits only its bounded window");
    check((await bounded(output.next())).value === 0n);
    check(await progress(9n) === 9n, "pulling one item grants exactly one replacement credit");
    let sum = 0n; for await (const n of output) sum += n;
    check(sum === 496n && await bounded(scope.ended()) === "completed");
    check((await output.next()).done);
    call = target.start("duplex", [1n]); scope = await bounded(call.streams());
    check(await bounded(call.result) === 1n);
    const sender = await scope.sender(1n), receiver = await scope.receiver(1n);
    const produce = (async () => { for (let n = 0n; n < 24n; n++) await sender.send(n); await sender.close(); })();
    sum = 0n; for await (const n of receiver) sum += n;
    await bounded(produce); check(sum === 552n && await bounded(scope.ended()) === "completed");
    call = target.start("nested-input", [1n]); scope = await bounded(call.streams());
    const outerInput = await scope.sender(1n); await outerInput.send(2n); await outerInput.close();
    const childInput = await scope.sender(2n); await childInput.send(101n); await childInput.close();
    check(await bounded(call.result) === 101n && await bounded(scope.ended()) === "completed");
    call = target.start("nested-output"); scope = await bounded(call.streams()); await call.result;
    const outerOutput = await scope.receiver(1n); check((await bounded(outerOutput.next())).value === 2n);
    check((await bounded(outerOutput.next())).done);
    const childOutput = await scope.receiver(2n); check((await bounded(childOutput.next())).value === 99n);
    check((await bounded(childOutput.next())).done && await bounded(scope.ended()) === "completed");
    call = target.start("relay", [1n]); scope = await bounded(call.streams()); await call.result;
    const relayInput = await scope.sender(1n), relayOutput = await scope.receiver(1n), typeId = "test:typescript-streams@1.0.0/values/reading";
    await relayInput.send(new sdk.Named(typeId, { value: (1n << 64n) - 1n, owner: world.entity(1n) })); await relayInput.close();
    const reading = (await bounded(relayOutput.next())).value;
    check(reading instanceof sdk.Named && reading.value.value === (1n << 64n) - 1n && reading.value.owner.scope === world.scope);
    check((await bounded(relayOutput.next())).done && await bounded(scope.ended()) === "completed");
    call = target.start("failure"); scope = await bounded(call.streams()); await call.result;
    const failed = await scope.receiver(1n); check((await bounded(failed.next())).value === 42n);
    check((await rejects(() => bounded(failed.next()), sdk.StreamError)).reason === "fixture_failed");
    check(await bounded(scope.ended()) === "completed" && (await failed.next()).done);
    // Pause blocks new admissions while already admitted output continues to its EOF.
    call = target.start("output"); scope = await call.streams(); await call.result;
    await world.lifecycle(sdk.LifecycleAction.Pause);
    const denied = target.start("output"); await rejects(() => denied.result, sdk.RemoteError);
    let count = 0; for await (const _ of await scope.receiver(1n)) count++;
    check(count === 32 && await bounded(scope.ended()) === "completed");
    await world.lifecycle(sdk.LifecycleAction.Start);
    await ready();
    call = target.start("output"); scope = await call.streams(); await call.result;
    await hostControl("stream-unregister", handle.toString());
    const unavailable = target.start("output"); await rejects(() => unavailable.result, sdk.RemoteError);
    await hostControl("stream-register", handle.toString());
    count = 0; for await (const _ of await scope.receiver(1n)) count++;
    check(count === 32 && await bounded(scope.ended()) === "completed", "unregistration preserves original admitted streams");
    call = target.start("input", [1n]); scope = await call.streams();
    const failedInput = await scope.sender(1n);
    await rejects(() => failedInput.fail("x".repeat(257)), sdk.ValueError);
    const failedResult = rejects(() => call.result, sdk.FrameworkError);
    await failedInput.fail("fixture_input_failure"); await bounded(failedResult);
    check(await bounded(scope.ended()) !== "completed");
    call = target.start("output", [], { deadlineMs: 1000 }); scope = await call.streams(); await call.result;
    check((await bounded(scope.ended())) !== "completed", "the original deadline survives a returned method result");
    await rejects(() => scope.receiver(1n), sdk.StreamError);
    call = target.start("output"); scope = await call.streams(); await call.result;
    await world.lifecycle(sdk.LifecycleAction.Stop); check((await bounded(scope.ended())) !== "completed");
    await rejects(() => scope.receiver(1n), sdk.StreamError);
    await world.lifecycle(sdk.LifecycleAction.Start);
    await ready();
    const abort = new AbortController(), options = { signal: abort.signal }; call = target.start("output", [], options); scope = await call.streams(); await call.result;
    options.signal = new AbortController().signal;
    abort.abort(); check(await bounded(scope.ended()) === "local_cancelled");
    call = target.start("output"); scope = await call.streams(); await call.result;
    const interrupted = await scope.receiver(1n); for await (const _ of interrupted) break;
    check(await bounded(scope.ended()) === "local_cancelled", "iterator break cancels unfinished invocation");
    call = target.start("output"); scope = await call.streams(); await call.result;
    client.close(); check(await bounded(scope.ended()) === "transport_disconnected");
    await rejects(() => scope.receiver(1n), sdk.StreamError);
    return { checks };
  } finally {
    if (!client.closed && world) await world.lifecycle(sdk.LifecycleAction.Stop).catch(() => {});
    client.close();
    const cleanup = await sdk.Client.connect(url, token, { capabilities: [0, 4] }).catch(() => undefined);
    if (cleanup) try { await (await cleanup.world(handle)).lifecycle(sdk.LifecycleAction.Stop); } finally { cleanup.close(); }
  }
}
