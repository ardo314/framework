// The same installed-package reactive acceptance runs in Node and a real browser against Rust.
import { READ_TOKEN } from "./online.mjs";
export async function runSubscriptions(sdk, generated, clone, stale, url, token, handle) {
  let checks = 0;
  const check = (v, message = "reactive assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type) => {
    try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); return; }
    throw new Error(`expected ${type.name}`);
  };
  const next = async feed => {
    let timer;
    try { return (await Promise.race([feed.next(), new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error("observation timed out")), 5000);
    })])).value; } finally { clearTimeout(timer); }
  };
  const client = await sdk.Client.connect(url, token, { capabilities: [0, 1, 4] }), clients = [client], entities = [], feeds = [];
  let world;
  try {
    world = await client.world(handle); const other = await client.world(handle === 1n ? 2n : 1n);
    const writer = await sdk.Client.connect(url, token), writerWorld = await writer.world(handle); clients.push(writer);
    const Counter = generated.test_sdk_v1_0_0.counter.Value, Copy = clone.test_sdk_v1_0_0.counter.Value;
    const Label = generated.test_typescript_world_v1_0_0.label.Value, prefix = "test:typescript-world@1.0.0/";
    const a = await world.createEntity(), b = await world.createEntity(); entities.push(a, b);
    const plan = { filter: { entities: [a, b], all: [sdk.Presence.component(Counter.TYPE_ID)] }, project: [Counter, Copy, Counter.TYPE_ID, Label] };
    const pending = world.subscribeQuery(plan); plan.project.length = 0; plan.filter.entities.length = 0;
    const feed = await pending; feeds.push(feed);
    check(feed.current.rows.length === 0 && feed.sequence === 0n && feed.active);
    check(Object.isFrozen(feed.current.columns) && feed.current.columns.length === 4);
    await writerWorld.setComponent(writerWorld.entity(a.id), Counter.TYPE_ID, { value: 9007199254740993n });
    let change = await next(feed), cells = change.added[0].components;
    check(change.sequence === 1n && cells[0] instanceof Counter && cells[1] instanceof Copy && cells[2].value === 9007199254740993n && cells[3] === null);
    check(change.added[0].entity.scope === world.scope && Object.isFrozen(change) && Object.isFrozen(change.added));
    const old = feed.current;
    await writerWorld.setComponent(writerWorld.entity(a.id), Counter.TYPE_ID, { value: 9007199254740993n }); // Encoded equality does not emit.
    await writerWorld.setComponent(writerWorld.entity(a.id), Label.TYPE_ID, { text: "changed" });
    change = await next(feed); check(change.sequence === 2n && change.updated[0].components[3] instanceof Label);
    check(old.rows[0].components[3] === null && feed.current.rows[0].components[3].text === "changed");
    await new Counter({ value: 2n }).set(world, b); change = await next(feed);
    check(change.added[0].entity.id === b.id && feed.current.rows.map(row => row.entity.id).join() === [a.id, b.id].join());
    await Counter.remove(world, a); change = await next(feed);
    check(change.removed[0].id === a.id && change.removed[0].scope === world.scope && feed.current.rows.length === 1);
    await world.refreshSchemas(); await new Counter({ value: 3n }).set(world, b); change = await next(feed);
    check(change.updated[0].components[0] instanceof Counter && change.updated[0].components[0].value === 3n);
    check(await feed.close() && feed.current === null && !feed.active && (await feed.next()).done);
    await rejects(() => world.subscribeQuery({ project: [stale.test_sdk_v1_0_0.counter.Value] }), sdk.ValueError);
    await rejects(() => world.subscribeQuery({ filter: { entities: [other.entity(a.id)] } }), sdk.ValueError);

    const optional = await world.subscribeQuery({ filter: { entities: [b] }, project: [Counter] }); feeds.push(optional);
    check(optional.current.rows[0].components[0] instanceof Counter);
    await Counter.remove(world, b); change = await next(optional);
    check(change.updated[0].components[0] === null && change.removed.length === 0 && optional.current.rows.length === 1);
    await optional.close();
    const graph = await world.subscribeQuery({ filter: { entities: [a] }, project: [Counter],
      related: [{ path: [{ typeId: prefix + "parent" }], target: { all: [sdk.Presence.component(Counter.TYPE_ID)] } }] }); feeds.push(graph);
    check(graph.current.rows.length === 0);
    await new Counter({ value: 4n }).set(world, b); await world.addRelationship(a, prefix + "parent", b);
    change = await next(graph); check(change.added[0].entity.id === a.id && change.added[0].components[0] === null);
    await world.deleteEntity(b); entities.pop(); change = await next(graph);
    check(change.removed[0].id === a.id && graph.current.rows.length === 0); await graph.close();
    const iterated = await world.subscribeQuery({ filter: { entities: [a] }, project: [Counter] }); feeds.push(iterated);
    const iterating = (async () => { for await (const value of iterated) { check(value.updated[0].components[0] instanceof Counter); break; } })();
    await new Counter({ value: 5n }).set(world, a); await iterating;
    check(!iterated.active && iterated.current === null, "breaking async iteration waits for cancellation");

    const instances = await world.subscribeInstances(); feeds.push(instances);
    check(instances.current.scope === world.scope && instances.current.services.some(s => s.typeId === prefix + "owned" && s.availability === sdk.Availability.Available));
    const initial = instances.current;
    await world.attachBehaviour(a, prefix + "marker"); let instanceChange = await next(instances);
    check(instanceChange.snapshot.behaviours.some(b => b.address.entity.id === a.id && b.availability === sdk.Availability.Unavailable));
    check(!initial.behaviours.some(b => b.address.entity.id === a.id));
    await world.detachBehaviour(a, prefix + "marker"); instanceChange = await next(instances);
    check(!instanceChange.snapshot.behaviours.some(b => b.address.entity.id === a.id));
    await instances.close();
    const watch = world.observeLifecycle(), isolated = other.observeLifecycle(); feeds.push(watch, isolated);
    check(watch.current === null && isolated.current === null);
    const started = await world.lifecycle(sdk.LifecycleAction.Start); let status = await next(watch);
    check(status.state === sdk.WorldState.Running && status.generation === started.generation && status.scope === world.scope);
    await world.lifecycle(sdk.LifecycleAction.Pause); status = await next(watch);
    check(status.state === sdk.WorldState.Paused && watch.current === status && isolated.current === null);
    await world.lifecycle(sdk.LifecycleAction.Stop); status = await next(watch);
    check(status.state === sdk.WorldState.Inactive && watch.sequence === status.generation);
    check(await watch.close() && (await watch.next()).done); await isolated.close();
    const reader = await sdk.Client.connect(url, READ_TOKEN, { capabilities: [0] }); clients.push(reader);
    const readWorld = await reader.world(1n), readFeed = await readWorld.subscribeQuery({ filter: { entities: [] } }); feeds.push(readFeed);
    check(readFeed.current.rows.length === 0); await readFeed.close();
    const disconnect = await world.subscribeInstances(); feeds.push(disconnect);
    const wait = rejects(() => disconnect.next(), sdk.ClosedError); client.close(); await wait;
    check(!disconnect.active && disconnect.current === null && await disconnect.close() === false);
    const fresh = await writerWorld.subscribeQuery({ filter: { entities: [] } }); feeds.push(fresh);
    check(fresh.sequence === 0n && fresh.current.rows.length === 0); await fresh.close();
    return { checks };
  } finally {
    for (const feed of feeds) await feed.close().catch(() => {});
    // The mutation session remains independent of the deliberately disconnected observer.
    if (clients[1] && !clients[1].closed) {
      const cleanup = await clients[1].world(handle);
      for (const entity of entities) await cleanup.deleteEntity(cleanup.entity(entity.id));
    }
    for (const client of clients) client.close();
  }
}
