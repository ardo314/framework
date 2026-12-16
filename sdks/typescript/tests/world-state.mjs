// Shared Node/browser acceptance against actual persistent instances and fixture execution ownership.
import { READ_TOKEN } from "./online.mjs";
const PREFIX = "test:typescript-world@1.0.0/", MARKER = PREFIX + "marker", OWNED_MARKER = PREFIX + "owned-marker";
const SINGLETON = PREFIX + "singleton", OWNED = PREFIX + "owned", SYSTEM = PREFIX + "processing";
const COUNTER = "test:sdk@1.0.0/counter";
export async function runWorldState(sdk, url, token, handle) {
  let checks = 0;
  const check = (v, message = "world state assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type, code) => {
    try { await action(); } catch (error) {
      check(error instanceof type, `expected ${type.name}, got ${error}`);
      if (code) check(error.code === code, `expected ${code}, got ${error.code}`); return;
    }
    throw new Error(`expected ${type.name}`);
  };
  const clients = [], entities = [];
  const connect = async (credential = token, capabilities = [0, 1, 4]) => {
    const client = await sdk.Client.connect(url, credential, { capabilities }); clients.push(client); return client;
  };
  let client, world;
  try {
    client = await connect(); world = await client.world(handle); const other = await client.world(handle === 1n ? 2n : 1n);
    const otherBefore = await other.lifecycle();
    const reader = await connect(READ_TOKEN), readWorld = await reader.world(1n);
    const ordinary = await connect(token, [0, 1]), ordinaryWorld = await ordinary.world(handle);
    check(client.capabilities.join() === "0,1,4");
    const create = async () => { const entity = await world.createEntity(); entities.push(entity); return entity; };
    const entity = await create(), empty = await world.instances(entity);
    check(empty.behaviours.length === 0 && empty.scope === world.scope);
    check(empty.services.some(s => s.typeId === OWNED && s.availability === sdk.Availability.Available));
    check(empty.reports.length === 1 && empty.reports[0].status === (handle === 1n ? sdk.PluginState.Ready : sdk.PluginState.Failed));
    check(empty.reports[0].message === (handle === 1n ? "" : "fixture failure"));
    const initial = await world.lifecycle();
    check(initial.scope === world.scope && initial.state === sdk.WorldState.Inactive && typeof initial.generation === "bigint" && Object.isFrozen(initial));
    const seed = await world.instances(world.entity(1n));
    check(seed.behaviours.some(b => b.address.typeId === OWNED_MARKER && b.availability === sdk.Availability.Available));
    check(seed.behaviours.every(b => b.address.entity.id === 1n && b.address.entity.scope === world.scope));
    check(Object.isFrozen(seed) && Object.isFrozen(seed.behaviours) && Object.isFrozen(seed.behaviours[0]) && Object.isFrozen(seed.reports[0]));
    await world.attachBehaviour(entity, MARKER); await world.attachBehaviour(entity, MARKER);
    const attached = await world.instances(entity);
    check(attached.behaviours.length === 1 && attached.behaviours[0].availability === sdk.Availability.Unavailable);
    check((await world.query({ filter: { entities: [entity], all: [sdk.Presence.interface(PREFIX + "root")] } })).rows.length === 1);
    await world.declareService(SINGLETON); await world.declareService(SINGLETON);
    await world.declareSystem(SYSTEM); await world.declareSystem(SYSTEM);
    const declared = await world.instances(entity);
    check(declared.services.filter(s => s.typeId === SINGLETON).length === 1);
    check(declared.systems.length === 1 && declared.systems[0].typeId === SYSTEM && declared.systems[0].scope === world.scope);
    check(declared.services.find(s => s.typeId === SINGLETON).availability === sdk.Availability.Unavailable && declared.systems[0].availability === sdk.Availability.Unavailable);
    check(empty.systems.length === 0, "earlier diagnostics are detached from later declarations");
    await rejects(() => world.removeService(OWNED), sdk.RemoteError, "in_use");
    await rejects(() => world.detachBehaviour(world.entity(1n), OWNED_MARKER), sdk.RemoteError, "in_use");
    await rejects(() => ordinaryWorld.lifecycle(sdk.LifecycleAction.Start), sdk.RemoteError, "forbidden");
    await rejects(() => readWorld.lifecycle(sdk.LifecycleAction.Start), sdk.RemoteError, "forbidden");
    const running = await world.lifecycle(sdk.LifecycleAction.Start);
    check(running.state === sdk.WorldState.Running && running.generation > initial.generation);
    check((await world.lifecycle(sdk.LifecycleAction.Start)).generation === running.generation);
    const pending = await world.instances(); check(pending.reports.length === 1 && pending.reports[0].status === sdk.PluginState.Pending && pending.reports[0].message === "");
    check(pending.services.find(s => s.typeId === OWNED).availability === sdk.Availability.Available);
    const paused = await world.lifecycle(sdk.LifecycleAction.Pause);
    check(paused.state === sdk.WorldState.Paused && paused.generation > running.generation);
    check((await world.lifecycle(sdk.LifecycleAction.Pause)).generation === paused.generation);
    await world.setComponent(entity, COUNTER, { value: 123n });
    check((await world.getComponent(entity, COUNTER)).value.value === 123n, "paused worlds remain editable");
    const resumed = await world.lifecycle(sdk.LifecycleAction.Start);
    check(resumed.state === sdk.WorldState.Running && resumed.generation > paused.generation);
    const stopped = await world.lifecycle(sdk.LifecycleAction.Stop);
    check(stopped.state === sdk.WorldState.Inactive && stopped.generation > resumed.generation);
    check((await world.lifecycle(sdk.LifecycleAction.Stop)).generation === stopped.generation);
    const after = await world.instances(entity);
    check(after.behaviours.length === 1 && after.services.some(s => s.typeId === OWNED) && after.systems.length === 1, "stop preserves declarations");
    const otherAfter = await other.lifecycle();
    check(otherAfter.state === otherBefore.state && otherAfter.generation === otherBefore.generation, "lifecycle is world-isolated");
    // A second session sees persistent state; filtered behaviour diagnostics still include global singletons/reports.
    const peer = await connect(), peerWorld = await peer.world(handle), peerEntity = peerWorld.entity(entity.id);
    const observed = await peerWorld.instances(peerEntity);
    check(observed.behaviours.length === 1 && observed.services.length === after.services.length && observed.systems.length === 1);
    check(observed.behaviours[0].address.entity.scope === peerWorld.scope && observed.scope !== after.scope);
    check((await peerWorld.lifecycle()).generation === stopped.generation);
    check(await world.detachBehaviour(entity, MARKER)); check(!await world.detachBehaviour(entity, MARKER));
    check(await world.removeService(SINGLETON)); check(!await world.removeService(SINGLETON));
    check(await world.removeSystem(SYSTEM)); check(!await world.removeSystem(SYSTEM));
    const writer = await connect(token, [0, 1]), writerWorld = await writer.world(handle);
    await writerWorld.declareService(SINGLETON); await writerWorld.declareSystem(SYSTEM); writer.close();
    const persisted = await peerWorld.instances();
    check(persisted.services.some(s => s.typeId === SINGLETON) && persisted.systems.some(s => s.typeId === SYSTEM), "declarations survive their creator disconnecting");
    await world.removeService(SINGLETON); await world.removeSystem(SYSTEM);
    await world.attachBehaviour(entity, MARKER);
    await world.deleteEntity(entity);
    await rejects(() => world.instances(entity), sdk.RemoteError, "entity_not_found");
    check(!(await world.instances()).behaviours.some(b => b.address.entity.id === entity.id));
    await readWorld.instances(); await readWorld.lifecycle();
    for (const action of [
      () => readWorld.attachBehaviour(readWorld.entity(1n), MARKER), () => readWorld.detachBehaviour(readWorld.entity(1n), MARKER),
      () => readWorld.declareService(SINGLETON), () => readWorld.removeService(SINGLETON),
      () => readWorld.declareSystem(SYSTEM), () => readWorld.removeSystem(SYSTEM),
    ]) await rejects(action, sdk.RemoteError, "forbidden");
    for (const action of [
      () => world.attachBehaviour(other.entity(1n), MARKER), () => world.instances(other.entity(1n)),
      () => world.detachBehaviour(other.entity(1n), MARKER), () => world.attachBehaviour(world.entity(1n), SINGLETON),
      () => world.declareService(SYSTEM), () => world.declareSystem(SINGLETON), () => world.removeService(MARKER),
      () => world.removeSystem(COUNTER), () => world.declareService("unknown:package@1.0.0/service"),
      () => world.lifecycle(4), () => world.lifecycle(1n),
    ]) await rejects(action, sdk.ValueError);
    const abort = new AbortController(); abort.abort();
    await rejects(() => world.lifecycle(sdk.LifecycleAction.Start, { signal: abort.signal }), sdk.CancelledError);
    await rejects(() => world.instances(undefined, { signal: abort.signal }), sdk.CancelledError);
    const many = []; for (let i = 0; i < 129; i++) { const next = await create(); many.push(next); await world.attachBehaviour(next, MARKER); }
    await rejects(() => world.instances(), sdk.RemoteError, "result_limit");
    check((await world.instances(many[0])).behaviours.length === 1, "a bounded inspection still works after overflow");
    return { checks };
  } finally {
    try {
      if (world && !client.closed) for (const entity of entities.reverse()) {
        try { await world.deleteEntity(entity); }
        catch (error) { if (!(error instanceof sdk.RemoteError && error.code === "entity_not_found")) throw error; }
      }
    } finally { for (const connection of clients) connection.close(); }
  }
}
