// Finite query and graph acceptance shared by Node and a real browser, against Rust.
import { READ_TOKEN } from "./online.mjs";
const PREFIX = "test:typescript-world@1.0.0/", PARENT = PREFIX + "parent", LABEL = PREFIX + "label";
const COUNTER = "test:sdk@1.0.0/counter", REFERENCES = "test:sdk@1.0.0/references";
export async function runQueries(sdk, url, token, handle) {
  let checks = 0;
  const check = (v, message = "query assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type, code) => {
    try { await action(); } catch (error) {
      check(error instanceof type, `expected ${type.name}, got ${error}`);
      if (code) check(error.code === code, `expected ${code}, got ${error.code}`); return;
    }
    throw new Error(`expected ${type.name}`);
  };
  const client = await sdk.Client.connect(url, token);
  const created = [];
  let world, reader;
  try {
    reader = await sdk.Client.connect(url, READ_TOKEN);
    world = await client.world(handle); const other = await client.world(handle === 1n ? 2n : 1n);
    const readWorld = await reader.world(1n), p = sdk.Presence;
    const create = async () => { const entity = await world.createEntity(); created.push(entity); return entity; };
    const a = await create(), b = await create(), c = await create(), d = await create(), entities = [a, b, c, d];
    const ids = result => result.rows.map(row => row.entity.id).join();
    const select = filter => world.query({ filter: { entities, ...filter } });
    await world.setComponent(a, COUNTER, { value: 1n });
    await world.setComponent(c, COUNTER, { value: 3n });
    await world.setComponent(b, LABEL, { text: "B" });
    await world.setComponent(c, LABEL, { text: "C" });
    check(ids(await select({ all: [p.component(COUNTER)] })) === [a.id, c.id].join());
    check(ids(await select({ any: [p.component(COUNTER), p.component(LABEL)] })) === [a.id, b.id, c.id].join());
    check(ids(await select({ none: [p.component(COUNTER)] })) === [b.id, d.id].join());
    check(ids(await select({ all: [p.component(COUNTER)], any: [p.component(LABEL)], none: [p.component(REFERENCES)] })) === String(c.id));
    check(ids(await select({ all: [p.component(COUNTER)], none: [p.component(COUNTER)] })) === "");
    check(ids(await select({ entities: [c, a, a, world.entity((1n << 64n) - 1n)] })) === [a.id, c.id].join());
    check((await world.query({ filter: { entities: [] } })).rows.length === 0);
    check((await world.query({ filter: { entities: null } })).rows.length === (await world.query()).rows.length);
    const result = await world.query({ filter: { entities }, project: [COUNTER, LABEL, COUNTER] });
    check(ids(result) === entities.map(e => e.id).join());
    check(result.columns.map(c => c.typeId).join() === [COUNTER, LABEL, COUNTER].join());
    check(result.columns[0].fingerprint === world.schemas.fingerprint(COUNTER));
    check(result.rows[0].components[0].value === 1n && result.rows[0].components[1] === null && result.rows[0].components[2].value === 1n);
    check(result.rows[1].components[0] === null && result.rows[1].components[1].text === "B");
    check(result.rows[3].components.every(cell => cell === null));
    check(result.rows.every(row => row.entity.scope === world.scope));
    check(Object.isFrozen(result) && Object.isFrozen(result.rows) && Object.isFrozen(result.rows[0].components) && Object.isFrozen(result.columns[0]));
    result.rows[0].components[0].value = 99n;
    check(result.rows[0].components[2].value === 1n, "duplicate projection cells must be detached");
    await world.setComponent(a, COUNTER, { value: 9n });
    check(result.rows[0].components[2].value === 1n, "result values must remain detached from later mutations");
    await world.setComponent(a, REFERENCES, { owner: c, content: new sdk.Blob(world.scope, new Uint8Array(32)) });
    const references = (await world.query({ filter: { entities: [a] }, project: [REFERENCES] })).rows[0].components[0];
    check(references.owner.scope === world.scope && references.owner.id === c.id && references.content.scope === world.scope);
    check((await select({})).rows.every(row => row.components.length === 0));
    for (const predicate of [p.behaviour(PREFIX + "marker"), p.interface(PREFIX + "root"), p.interface(PREFIX + "left"), p.interface(PREFIX + "diamond")])
      check(ids(await world.query({ filter: { all: [predicate] } })) === "1", "persistent inherited presence must not need registration");
    check(ids(await world.query({ filter: { all: [p.behaviour("test:sdk@1.0.0/device")] } })) === "");

    check(await world.addRelationship(a, PARENT, b)); check(!await world.addRelationship(a, PARENT, b));
    for (const [source, target] of [[a, c], [b, d], [c, d], [d, a], [a, a]]) check(await world.addRelationship(source, PARENT, target));
    const edges = await world.relationships(); check(edges.length === 6 && Object.isFrozen(edges) && Object.isFrozen(edges[0]));
    check(edges.every(edge => edge.source.scope === world.scope && edge.target.scope === world.scope && edge.typeId === PARENT));
    const path = (steps, target) => ({ path: steps, target });
    const out = { typeId: PARENT }, incoming = { typeId: PARENT, incoming: true };
    const related = async (root, paths) => world.query({ filter: { entities: [root] }, related: paths });
    check(ids(await related(a, [path([out, out], { entities: [d] })])) === String(a.id), "multiple graph paths deduplicate roots");
    check(ids(await related(d, [path([incoming, incoming], { entities: [a] })])) === String(d.id));
    check(ids(await related(a, [path([out, incoming], { entities: [a] })])) === String(a.id));
    check(ids(await related(a, [path([out], { all: [p.component(LABEL)] }), path([out, out], { entities: [d] })])) === String(a.id));
    check(ids(await related(a, [path([out], { entities: [] })])) === "");
    check(ids(await related(a, [path(Array(32).fill(out), { entities: [a] })])) === String(a.id), "finite cycles/self-edges are supported");
    await rejects(() => related(a, [path(Array(33).fill(out), {})]), sdk.RemoteError, "result_limit");
    check(await world.removeRelationship(a, PARENT, b)); check(!await world.removeRelationship(a, PARENT, b));
    check(await world.addRelationship(a, PARENT, b));
    await world.deleteEntity(b);
    check((await world.relationships()).length === 4, "entity deletion removes incoming and outgoing edges");
    await rejects(() => world.addRelationship(a, PARENT, b), sdk.RemoteError, "entity_not_found");
    check((await readWorld.query({ filter: { entities: [readWorld.entity(1n)] }, project: [COUNTER] })).rows.length === 1);
    await readWorld.relationships();
    await rejects(() => readWorld.addRelationship(readWorld.entity(1n), PARENT, readWorld.entity(1n)), sdk.RemoteError, "forbidden");
    await rejects(() => readWorld.removeRelationship(readWorld.entity(1n), PARENT, readWorld.entity(1n)), sdk.RemoteError, "forbidden");
    for (const query of [
      { filter: { entities: [other.entity(1n)] } },
      { related: [path([out], { entities: [other.entity(1n)] })] },
      { project: [PREFIX + "marker"] }, { project: ["missing:package@1.0.0/value"] },
      { filter: { all: [p.behaviour(PREFIX + "singleton")] } },
      { filter: { all: [p.interface(COUNTER)] } },
      { related: [path([], {})] }, { related: [path([{ typeId: COUNTER }], {})] },
      { related: [path([{ typeId: PARENT, incoming: 1 }], {})] },
      { filter: { entites: [] } }, { related: [], filters: {} }, { project: "counter" },
    ]) await rejects(() => world.query(query), sdk.ValueError);
    await rejects(() => world.addRelationship(other.entity(a.id), PARENT, c), sdk.ValueError);
    await rejects(() => world.removeRelationship(a, PARENT, other.entity(c.id)), sdk.ValueError);
    await rejects(() => world.addRelationship(a, COUNTER, c), sdk.ValueError);
    const abort = new AbortController(); abort.abort();
    await rejects(() => world.query({}, { signal: abort.signal }), sdk.CancelledError);
    await rejects(() => world.relationships({ signal: abort.signal }), sdk.CancelledError);
    await rejects(() => world.query({ project: Array(129).fill(COUNTER) }), sdk.RemoteError, "result_limit");
    await rejects(() => world.query({ filter: { all: Array(1025).fill(p.component(COUNTER)) } }), sdk.RemoteError, "result_limit");
    // Both query and enumeration overflow must fail, never silently truncate.
    const overflow = []; for (let i = 0; i < 129; i++) overflow.push(await create());
    await rejects(() => world.query({ filter: { entities: overflow } }), sdk.RemoteError, "result_limit");
    for (const target of overflow) await world.addRelationship(a, PARENT, target);
    await rejects(() => world.relationships(), sdk.RemoteError, "result_limit");
    check((await world.query({ filter: { entities: [a] }, project: [COUNTER] })).rows[0].components[0].value === 9n, "failed large reads leave the session usable");
    const first = await world.browse({ kind: "entity" });
    check(first.rows.length === 100 && first.next !== null);
    const second = await world.browse({ kind: "entity", after: first.next });
    check(second.rows.length > 0 && second.rows[0].id > first.rows.at(-1).id);
    const newest = overflow.at(-1);
    check((await world.browse({ kind: "entity", search: newest.id.toString() })).rows.some(row => row.id === newest.id));
    const request = { kind: "component", entity: newest };
    const feed = await world.subscribeBrowse(request);
    try {
      check(feed.current.exists && feed.current.rows.length === 0);
      await world.setComponent(newest, COUNTER, { value: 18446744073709551615n });
      const { value: change } = await feed.next();
      check(change.snapshot.rows[0].typeId === COUNTER && change.snapshot.scope === world.scope);
      await world.deleteEntity(newest);
      check((await feed.next()).value.snapshot.exists === false);
      await rejects(() => other.browse(request), sdk.ValueError);
    } finally { check(await feed.close()); }
    check((await readWorld.browse({ kind: "entity", limit: 1 })).rows.length === 1);
    await rejects(() => world.browse({ kind: "entity", limit: 0 }), sdk.ValueError);
    await rejects(() => world.browse({ kind: "entity" }, { signal: abort.signal }), sdk.CancelledError);
    return { checks };
  } finally {
    try {
      if (world && !client.closed) for (const entity of created.reverse()) {
        try { await world.deleteEntity(entity); }
        catch (error) { if (!(error instanceof sdk.RemoteError && error.code === "entity_not_found")) throw error; }
      }
    } finally { reader?.close(); client.close(); }
  }
}
