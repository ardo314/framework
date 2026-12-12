// Schema installation is compiled by Rust; these same clients run in Node and a browser.
import { READ_TOKEN } from "./online.mjs";
const TYPES = "package test:typescript-installed-types@1.0.0; // comments are not reflected\ninterface values { type count = u64; }";
const APP = "package test:typescript-installed@1.0.0; component counter { use test:typescript-installed-types/values@1.0.0.{count}; value: count, owner: entity-ref }";
const ID = "test:typescript-installed@1.0.0/counter", COUNT = "test:typescript-installed-types@1.0.0/values/count";
const COUNTER = "test:sdk@1.0.0/counter";
export async function runSchemaControl(sdk, url, token, handle) {
  let checks = 0;
  const check = (v, message = "schema control assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type, code) => {
    try { await action(); } catch (error) {
      check(error instanceof type, `expected ${type.name}, got ${error}`);
      if (code) check(error.code === code, `expected ${code}, got ${error.code}`); return;
    }
    throw new Error(`expected ${type.name}`);
  };
  const clients = [], entities = [];
  const connect = async (credential = token, capabilities = [0, 1, 2]) => {
    const client = await sdk.Client.connect(url, credential, { capabilities }); clients.push(client); return client;
  };
  let client, world;
  try {
    client = await connect(); world = await client.world(handle);
    const peer = await connect(), peerWorld = await peer.world(handle), other = await client.world(handle === 1n ? 2n : 1n);
    const ordinary = await connect(token, [0, 1]), ordinaryWorld = await ordinary.world(handle);
    const reader = await connect(READ_TOKEN), readWorld = await reader.world(1n);
    check(client.capabilities.join() === "0,1,2");
    const scope = world.scope, original = world.schemas, originalCodec = world.codec, peerCodec = peerWorld.codec;
    const otherBefore = other.schemas.packages.map(p => p.package).join();
    const entity = await world.createEntity(); entities.push(entity);
    const before = await world.getComponent(entity, COUNTER);
    await rejects(() => ordinaryWorld.installSchemas([TYPES]), sdk.RemoteError, "forbidden");
    await rejects(() => readWorld.installSchemas([TYPES]), sdk.RemoteError, "forbidden");
    await rejects(() => world.installSchemas([APP]), sdk.RemoteError, "schema_error");
    await rejects(() => world.installSchemas(["package invalid:input@1.0.0; component bad {"]), sdk.RemoteError, "schema_error");
    await world.installSchemas([APP, TYPES]);
    check(world.schemas === original && world.codec === originalCodec, "installation must not replace the local view implicitly");
    await rejects(() => world.getComponent(entity, ID), sdk.ValueError);
    // Source metadata can include packages newer than this client's reflection snapshot.
    const fetched = await world.schemaSources();
    check(fetched.some(s => s.packageId === "test:typescript-installed@1.0.0"));
    check(fetched.every(s => s.fingerprint.startsWith("sha256:") && !s.source.includes("comments are not reflected")));
    check(Object.isFrozen(fetched) && Object.isFrozen(fetched[0]));
    const updated = await world.refreshSchemas();
    check(updated === world.schemas && world.codec !== originalCodec && world.scope === scope && world.codec.scope === originalCodec.scope);
    check(world === await client.world(handle), "refresh preserves the cached World object");
    check(updated.component(ID).length === 2);
    await rejects(() => original.component(ID), sdk.ValueError);
    await world.setComponent(entity, COUNTER, { value: 42n }, before.revision);
    check((await world.getComponent(entity, COUNTER)).value.value === 42n, "refresh preserves existing revision handles");
    const value = { value: new sdk.Named(COUNT, (1n << 64n) - 1n), owner: entity };
    await world.setComponent(entity, ID, value);
    const read = await world.getComponent(entity, ID);
    check(read.value.value.value === (1n << 64n) - 1n && read.value.owner.scope === scope);
    await peerWorld.refreshSchemas();
    const observed = await peerWorld.getComponent(peerWorld.entity(entity.id), ID);
    check(observed.value.owner.scope === peerWorld.scope && observed.value.owner.id === entity.id);
    check(peerWorld.codec !== peerCodec && peerWorld.scope !== scope);
    check((await other.refreshSchemas()).packages.map(p => p.package).join() === otherBefore, "installation is world-isolated");
    await world.installSchemas([TYPES, APP]);
    check((await world.refreshSchemas()).fingerprint(ID) === updated.fingerprint(ID), "identical packages install idempotently");
    await rejects(() => world.installSchemas([
      "package test:typescript-atomic@1.0.0; component fresh { value: u64 }",
      "package test:sdk@1.0.0; component counter { value: u32 }",
    ]), sdk.RemoteError, "schema_conflict");
    await world.refreshSchemas();
    await rejects(() => world.schemas.component("test:typescript-atomic@1.0.0/fresh"), sdk.ValueError);
    await world.installSchemas([TYPES, APP.replace("test:typescript-installed@1.0.0", "test:typescript-installed@2.0.0")]);
    const latest = await world.refreshSchemas();
    check(latest.component("test:typescript-installed@2.0.0/counter").length === 2 && latest.fingerprint(ID) === updated.fingerprint(ID));
    const oldCodecValue = new sdk.ValueCodec(updated, scope).decodeComponent(ID, world.codec.encodeComponent(ID, value));
    check(oldCodecValue.owner.scope === scope, "previous codecs remain usable as immutable snapshots");
    const queried = await world.query({ filter: { entities: [entity] }, project: [ID] });
    check(queried.rows[0].components[0].value.value === (1n << 64n) - 1n);
    const abort = new AbortController(); abort.abort();
    for (const action of [() => world.refreshSchemas({ signal: abort.signal }), () => world.schemaSources({ signal: abort.signal }),
      () => world.installSchemas([TYPES], { signal: abort.signal })]) await rejects(action, sdk.CancelledError);
    const sources = await world.schemaSources();
    check(sources.length === latest.packages.length && sources.every(s => latest.fingerprint(s.packageId) === s.fingerprint));
    await readWorld.refreshSchemas(); check((await readWorld.schemaSources()).length >= 2);
    const fingerprints = latest.packages.map(pkg => [pkg.package, latest.fingerprint(pkg.package)]).sort();
    return { checks, sources, fingerprints };
  } finally {
    try { if (world && !client.closed) for (const entity of entities) await world.deleteEntity(entity); }
    finally { for (const connection of clients) connection.close(); }
  }
}
