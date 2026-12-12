// Fresh Rust-generated classes exercise the shared online API in Node and a browser.
import { READ_TOKEN } from "./online.mjs";
export async function runComponentAdapters(sdk, generated, clone, stale, url, token, handle) {
  let checks = 0;
  const check = (v, message = "component adapter assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type, code) => {
    try { await action(); } catch (error) {
      check(error instanceof type, `expected ${type.name}, got ${error}`);
      if (code) check(error.code === code, `expected ${code}, got ${error.code}`); return;
    }
    throw new Error(`expected ${type.name}`);
  };
  const live = generated.test_sdk_v1_0_0, schema = generated.test_typescript_world_v1_0_0;
  const Counter = live.counter.Value, References = live.references.Value, Label = schema.label.Value;
  const CopiedCounter = clone.test_sdk_v1_0_0.counter.Value, StaleCounter = stale.test_sdk_v1_0_0.counter.Value;
  const client = await sdk.Client.connect(url, token), connections = [client], entities = [];
  let world;
  try {
    world = await client.world(handle); const other = await client.world(handle === 1n ? 2n : 1n);
    const a = await world.createEntity(), b = await world.createEntity(); entities.push(a, b);
    const missing = await Counter.get(world, a); check(missing.value === null);
    const absentRows = await Counter.query(world, { filter: { entities: [a, b] } });
    check(absentRows.rows.length === 2 && absentRows.rows.every(row => row.components[0] === null));
    const value = new Counter({ value: (1n << 64n) - 1n });
    await value.set(world, a, missing.revision);
    const present = await world.getComponent(a, Counter);
    check(present.value instanceof Counter && present.value.value === (1n << 64n) - 1n);
    await rejects(() => value.set(world, a, missing.revision), sdk.RemoteError, "revision_conflict");
    await world.setComponent(a, Counter, new Counter({ value: 7n }), present.revision);
    await new Label({ text: "B" }).set(world, b);
    const result = await world.query({ filter: { entities: [a, b] }, project: [Counter, Label, Counter.TYPE_ID, CopiedCounter] });
    check(result.columns.map(c => c.typeId).join() === [Counter.TYPE_ID, Label.TYPE_ID, Counter.TYPE_ID, Counter.TYPE_ID].join());
    const cells = result.rows[0].components;
    check(cells[0] instanceof Counter && cells[0].value === 7n && cells[1] === null);
    check(!(cells[2] instanceof sdk.ValueBinding) && cells[2].value === 7n);
    check(cells[3] instanceof CopiedCounter && !(cells[3] instanceof Counter));
    check(cells[0] !== cells[3] && Object.isFrozen(cells) && Object.isFrozen(result));
    check(result.rows[1].components[0] === null && result.rows[1].components[1] instanceof Label);
    check((await Counter.query(world, { filter: { entities: [a] } })).rows[0].components[0] instanceof Counter);
    check((await CopiedCounter.get(world, a)).value instanceof CopiedCounter);
    await new CopiedCounter({ value: 8n }).set(world, a);
    check((await Counter.get(world, a)).value.value === 8n);
    const references = new References({ owner: b, content: new sdk.Blob(world.scope, new Uint8Array(32)) });
    await references.set(world, a);
    const restored = await References.get(world, a);
    check(restored.value instanceof References && restored.value.owner.scope === world.scope && restored.value.owner.id === b.id);
    const Wrapped = schema.wrapped.Value, Count = live.values.Count;
    await new Wrapped({ value: new Count({ value: 9007199254740993n }), owner: b }).set(world, a);
    const wrapped = (await world.query({ filter: { entities: [a] }, project: [Wrapped] })).rows[0].components[0];
    check(wrapped instanceof Wrapped && wrapped.value instanceof Count && wrapped.value.value === 9007199254740993n && wrapped.owner.scope === world.scope);
    const Methods = schema.methods.Value, methods = new Methods({ set3: 1n, set2: 2n, get: 3n, remove: 4n, query: 5n });
    await methods.set(world, a); const methodsRead = (await Methods.get(world, a)).value;
    check(methodsRead.set3 === 1n && methodsRead.set2 === 2n && methodsRead.get === 3n && typeof methodsRead.set === "function");
    const Empty = schema.empty.Value; await new Empty({}).set(world, a);
    check((await Empty.get(world, a)).value instanceof Empty);
    for (const action of [
      () => StaleCounter.get(world, b), () => StaleCounter.remove(world, b), () => StaleCounter.query(world, { filter: { entities: [] } }),
      () => new StaleCounter({ value: 1 }).set(world, b), () => world.query({ filter: { entities: [] }, project: [StaleCounter] }),
      () => stale.test_typescript_world_v1_0_0.wrapped.Value.get(world, b),
      () => world.setComponent(a, Counter, new CopiedCounter({ value: 1n })),
      () => world.setComponent(a, Counter, new schema.counter_copy.Value({ value: 1n })),
      () => world.setComponent(a, Counter, { value: 1n }),
      () => world.getComponent(a, live.values.Count), () => world.query({ project: [live.values.Count] }),
      () => Counter.query(world, { project: [Label] }), () => Counter.query(world, null),
      () => Counter.get(world, other.entity(a.id)), () => Counter.remove(world, other.entity(a.id)),
      () => new References({ owner: other.entity(b.id), content: references.content }).set(world, a),
      () => new Wrapped({ value: new clone.test_sdk_v1_0_0.values.Count({ value: 1n }), owner: b }).set(world, a),
    ]) await rejects(action, sdk.ValueError);
    const beforeRefresh = await Counter.get(world, a), scope = world.scope;
    await world.refreshSchemas(); await new Counter({ value: 9n }).set(world, a, beforeRefresh.revision);
    check(world.scope === scope && (await Counter.get(world, a)).value instanceof Counter);
    const fresh = await Counter.get(world, a); check(await Counter.remove(world, a, fresh.revision)); check(!await Counter.remove(world, a));
    const reader = await sdk.Client.connect(url, READ_TOKEN); connections.push(reader); const readWorld = await reader.world(1n);
    check((await Counter.get(readWorld, readWorld.entity(1n))).value instanceof Counter);
    await rejects(() => new Counter({ value: 1n }).set(readWorld, readWorld.entity(1n)), sdk.RemoteError, "forbidden");
    const abort = new AbortController(); abort.abort();
    await rejects(() => Counter.get(world, a, { signal: abort.signal }), sdk.CancelledError);
    await rejects(() => Counter.query(world, {}, { signal: abort.signal }), sdk.CancelledError);
    return { checks };
  } finally {
    try { if (world && !client.closed) for (const entity of entities) await world.deleteEntity(entity); }
    finally { for (const connection of connections) connection.close(); }
  }
}
