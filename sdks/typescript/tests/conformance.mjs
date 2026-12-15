// Combined public APIs against a separate installed-SDK process and independent Rust checker.
import { admitBlobUpload } from "./blob-fixture.mjs";
export async function runConformance(sdk, generated, url, token, handle, control) {
  let checks = 0;
  const check = (v, message = "combined SDK conformance failed") => { checks++; if (!v) throw Error(message); };
  const bounded = async promise => { let timer; try { return await Promise.race([promise, new Promise((_, reject) => {
    timer = setTimeout(() => reject(Error("combined conformance timed out")), 15000);
  })]); } finally { clearTimeout(timer); } };
  const rejects = async (action, type, code) => {
    try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); if (code) check(error.code === code, `expected ${code}, got ${error.code}`); return; }
    throw Error(`expected ${type.name}`);
  };
  const until = async predicate => { const end = performance.now() + 5000; while (!await predicate()) {
    if (performance.now() > end) throw Error("combined state did not settle"); await new Promise(resolve => setTimeout(resolve, 5));
  } };
  const schema = generated.test_python_conformance_v1_0_0, clients = [], feeds = [], entities = [];
  let world, controller;
  try {
    controller = await sdk.Client.connect(url, token, { capabilities: [0,1,4,5] }); clients.push(controller);
    const hostWorld = await controller.world(handle); await hostWorld.declareService(schema.worker.TYPE_ID);
    await hostWorld.lifecycle(sdk.LifecycleAction.Start); await control("spawn");
    const caller = await sdk.Client.connect(url, token, { capabilities: [0,5], maxPending: 1, maxTransfers: 1, maxBulkBytes: 4 * 1024 * 1024 }); clients.push(caller);
    world = await caller.world(handle); const target = new schema.worker.Client(world);
    const payload = Uint8Array.from({ length: 2 * 1024 * 1024 }, (_, i) => (i * 13 + Number(handle)) % 251);
    const entity = await hostWorld.createEntity(); entities.push(entity);
    const blob = await admitBlobUpload(sdk, options => hostWorld.blobs.uploadBytes(payload, options));
    const asset = edition => new schema.values.Asset({ entity: world.entity(entity.id), content: new sdk.Blob(world.scope, blob.key), payload, edition });
    // A concrete registration and a running world do not implicitly confer readiness.
    await rejects(() => target.process(asset(0n)).result, sdk.RemoteError, "plugin_not_ready");
    await control("ready"); await until(async () => (await hostWorld.instances()).reports.every(r => r.status === sdk.PluginState.Ready));
    const events = await schema.worker.Events.Committed.source(world, schema.worker.TYPE_ID).subscribe(); feeds.push(events);
    const state = await world.subscribeQuery({ filter: { entities: [world.entity(entity.id)] }, project: [schema.asset_state.Value, schema.verified.Value] }); feeds.push(state);
    check(state.current.rows[0].components.every(v => v === null));
    const observe = async edition => {
      const event = await bounded(events.next()); check(!event.done && event.value.payload instanceof schema.values.Notice);
      check(event.value.payload.edition === edition && event.value.payload.entity.id === entity.id && event.value.payload.content.scope === world.scope);
      while (true) {
        const change = await bounded(state.next()); check(!change.done);
        const row = [...change.value.added, ...change.value.updated][0];
        if (row?.components[1]?.edition === edition) {
          check(row.components[0] instanceof schema.asset_state.Value && row.components[0].edition === edition && row.components[1] instanceof schema.verified.Value);
          break;
        }
      }
    };
    const consume = async (scope, handle, edition) => {
      const values = []; for await (const value of await scope.receiver(handle)) values.push(value);
      check(values.length === 20 && values.every((v, i) => v === edition * 100n + BigInt(i)));
      check(await bounded(scope.ended()) === "completed");
    };
    const output = async (call, expected, admission = false) => {
      const scope = await bounded(call.streams());
      if (admission) await rejects(() => world.instances(), sdk.BusyError);
      const result = await bounded(call.result);
      check(result instanceof schema.values.Output && result.asset instanceof schema.values.Asset && result.updates instanceof sdk.Stream);
      check(result.asset.entity.scope === world.scope && result.asset.entity.id === entity.id && result.asset.content.scope === world.scope);
      check(result.asset.edition === expected.edition && result.asset.payload.length === expected.payload.length && result.asset.payload.every((v, i) => v === expected.payload[i]));
      return { scope, result };
    };
    for (const edition of [1n,2n]) {
      const value = asset(edition), { scope, result } = await output(target.process(value), value, true);
      await consume(scope, result.updates, edition); await observe(edition);
      const status = await control("counts"); check(status.failures.length === 0 && status.tasks === 0);
    }
    // Kill the actual process while a returned stream is held open at bounded credit.
    const instances = await world.subscribeInstances(); feeds.push(instances);
    const value = asset(3n), previous = await output(target.process(value), value);
    const oldReceiver = await previous.scope.receiver(previous.result.updates); await observe(3n);
    const before = events.sequence; await control("kill");
    check(await bounded(previous.scope.ended()) === "call_ended");
    await rejects(() => oldReceiver.next(), sdk.StreamError);
    let unavailable = false;
    while (!unavailable) {
      const change = await bounded(instances.next()); check(!change.done);
      unavailable = change.value.snapshot.services.some(s => s.typeId === schema.worker.TYPE_ID && s.availability === sdk.Availability.Unavailable);
    }
    check((await schema.asset_state.Value.get(world, world.entity(entity.id))).value.edition === 3n);
    await until(async () => {
      try {
        check((await world.blobs.readRange(new sdk.Blob(world.scope, blob.key), 0n, 1)).data[0] === payload[0]);
        return true;
      } catch (error) {
        if (error instanceof sdk.HttpError && error.status === 429) return false;
        throw error;
      }
    });
    await rejects(() => target.process(asset(4n)).result, sdk.RemoteError, "implementation_unavailable");
    await control("spawn"); await rejects(() => target.process(asset(4n)).result, sdk.RemoteError, "plugin_not_ready");
    await control("ready");
    const rebound = await output(target.process(asset(4n)), asset(4n)); await consume(rebound.scope, rebound.result.updates, 4n); await observe(4n);
    check(events.sequence === before + 1n, "owner replacement must not replay publication or reset its live sequence");
    await rejects(() => previous.scope.receiver(previous.result.updates), sdk.StreamError);
    await instances.close();
    // Pause permits admitted work to finish; stop terminates it and requires new readiness.
    await control("hold"); const paused = await output(target.process(asset(5n)), asset(5n)); await observe(5n);
    await hostWorld.lifecycle(sdk.LifecycleAction.Pause);
    await rejects(() => target.process(asset(6n)).result, sdk.RemoteError, "world_inactive");
    await control("release"); await consume(paused.scope, paused.result.updates, 5n);
    await hostWorld.lifecycle(sdk.LifecycleAction.Start); await control("ready");
    await until(async () => (await hostWorld.instances()).reports.every(r => r.status === sdk.PluginState.Ready));
    await control("hold"); const stopped = await output(target.process(asset(6n)), asset(6n)); await observe(6n);
    const stoppedReceiver = await stopped.scope.receiver(stopped.result.updates);
    await hostWorld.lifecycle(sdk.LifecycleAction.Stop); check(await bounded(stopped.scope.ended()) === "world_stopped");
    await rejects(() => stoppedReceiver.next(), sdk.StreamError);
    await hostWorld.lifecycle(sdk.LifecycleAction.Start);
    await rejects(() => target.process(asset(7n)).result, sdk.RemoteError, "plugin_not_ready");
    await control("release"); await control("ready"); await until(async () => (await hostWorld.instances()).reports.every(r => r.status === sdk.PluginState.Ready));
    // Exceed the lifetime scope count with successive complete calls to prove capacity is released.
    const small = Uint8Array.of(3,5,8), smallBlob = await admitBlobUpload(sdk, options => hostWorld.blobs.uploadBytes(small, options));
    for (let n = 0n; n < 36n; n++) {
      const value = new schema.values.Asset({ entity: world.entity(entity.id), content: new sdk.Blob(world.scope, smallBlob.key), payload: small, edition: 100n + n });
      const { scope, result } = await output(target.process(value), value); await consume(scope, result.updates, value.edition); await observe(value.edition);
      const status = await control("counts"); check(status.failures.length === 0 && status.tasks === 0);
    }
    // Local byte limits reject a large call before any state mutation or event publication.
    const limited = await sdk.Client.connect(url, token, { capabilities: [0,5], maxBulkBytes: 1024 * 1024, maxBlobBytes: 0n }); clients.push(limited);
    const limitWorld = await limited.world(handle), beforeCalls = (await control("counts")).calls;
    const limitedValue = new schema.values.Asset({ entity: limitWorld.entity(entity.id), content: new sdk.Blob(limitWorld.scope, blob.key), payload, edition: 999n });
    await rejects(() => new schema.worker.Client(limitWorld).process(limitedValue).result, sdk.ValueError);
    check((await control("counts")).calls === beforeCalls && (await schema.asset_state.Value.get(world, world.entity(entity.id))).value.edition === 135n);
    await events.close(); await state.close();
    for (let n = 0; n < 20; n++) { const feed = await world.subscribeInstances(); check(feed.current.scope === world.scope); await feed.close(); }
    // Reconnection creates new caller references and subscriptions without replay or owner recovery.
    const oldFeed = await world.subscribeInstances(); caller.close(); await rejects(() => oldFeed.next(), sdk.ClosedError);
    await rejects(() => target.process(asset(200n)).result, sdk.ClosedError);
    const fresh = await sdk.Client.connect(url, token, { capabilities: [0,5] }); clients.push(fresh); const freshWorld = await fresh.world(handle);
    await rejects(() => new schema.worker.Client(freshWorld).process(asset(201n)).result, sdk.ValueError);
    check((await schema.asset_state.Value.get(freshWorld, freshWorld.entity(entity.id))).value.edition === 135n);
    const freshFeed = await freshWorld.subscribeInstances(); check(freshFeed.current.scope === freshWorld.scope); await freshFeed.close();
    const status = await control("counts"); check(status.failures.length === 0 && status.tasks === 0 && !limited.closed && !fresh.closed);
    return { checks };
  } finally {
    for (const feed of feeds) await feed.close().catch(() => {});
    await control("kill").catch(() => {});
    if (controller && !controller.closed) {
      const view = await controller.world(handle); await view.lifecycle(sdk.LifecycleAction.Stop).catch(() => {});
      for (const entity of entities) await view.deleteEntity(entity).catch(() => {});
    }
    clients.forEach(c => c.close());
  }
}
