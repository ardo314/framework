// The same installed-package acceptance runs against the runtime in Node and a browser.
export const NATIVE_TOKEN = "typescript-conformance-native-credential-000001";
export const BROWSER_TOKEN = "typescript-conformance-browser-credential-00001";
export const READ_TOKEN = "typescript-conformance-read-credential-00000001";
const COUNTER = "test:sdk@1.0.0/counter", REFERENCES = "test:sdk@1.0.0/references";
export async function runOnline(sdk, url, token, handle) {
  let checks = 0;
  const check = (v, message = "online assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type, code) => {
    try { await action(); } catch (error) {
      check(error instanceof type, `expected ${type.name}, got ${error}`);
      if (code) check(error.code === code, `expected ${code}, got ${error.code}`); return;
    }
    throw new Error(`expected ${type.name}`);
  };
  const clients = [];
  const connect = async (credential = token, options = {}) => {
    const client = await sdk.Client.connect(url, credential, options); clients.push(client); return client;
  };
  try {
    await rejects(() => connect("invalid-credential-that-is-long-enough-0001"), sdk.RemoteError, "unauthorized");
    const client = await connect();
    check(client.worldHandles.length === 2 && client.worldHandles[0] === 1n && client.worldHandles[1] === 2n);
    check(client.capabilities.join() === "0,1");
    const [world, concurrent] = await Promise.all([client.world(handle), client.world(handle)]);
    check(world === concurrent && world === await client.world(handle), "world loads preserve scope identity");
    const other = await client.world(handle === 1n ? 2n : 1n);
    check(other.scope !== world.scope && other.schemas.fingerprint(COUNTER) === world.schemas.fingerprint(COUNTER));
    await rejects(() => client.world(999n), sdk.ValueError);
    const initial = await world.getComponent(world.entity(1n), COUNTER);
    check(initial.value.value === 42n);
    const entity = await world.createEntity(); check(entity.id > 1n && entity.scope === world.scope);
    const absent = await world.getComponent(entity, COUNTER); check(absent.value === null);
    await world.setComponent(entity, COUNTER, { value: 9007199254740993n }, absent.revision);
    const present = await world.getComponent(entity, COUNTER); check(present.value.value === 9007199254740993n);
    await rejects(() => world.setComponent(entity, COUNTER, { value: 7n }, absent.revision), sdk.RemoteError, "revision_conflict");
    await rejects(() => world.removeComponent(other.entity(entity.id), COUNTER), sdk.ValueError);
    await rejects(() => world.removeComponent(entity, REFERENCES, present.revision), sdk.ValueError);
    await rejects(() => world.removeComponent(world.entity(1n), COUNTER, present.revision), sdk.ValueError);
    await rejects(() => world.setComponent(entity, COUNTER, { value: 1 }), sdk.ValueError);
    await rejects(() => world.getComponent(entity, "test:sdk@1.0.0/worker"), sdk.ValueError);
    const refs = { owner: entity, content: new sdk.Blob(world.scope, new Uint8Array(32)) };
    await world.setComponent(entity, REFERENCES, refs);
    const roundtrip = await world.getComponent(entity, REFERENCES);
    check(roundtrip.value.owner.scope === world.scope && roundtrip.value.owner.id === entity.id);
    await rejects(() => world.setComponent(entity, REFERENCES, { ...refs, owner: other.entity(entity.id) }), sdk.ValueError);
    check(await world.removeComponent(entity, COUNTER, present.revision));
    check(!await world.removeComponent(entity, COUNTER));
    await world.deleteEntity(entity);
    await rejects(() => world.getComponent(entity, COUNTER), sdk.RemoteError, "entity_not_found");
    // Two independent sessions observe one authoritative component; revisions stay local.
    const peer = await connect(), peerWorld = await peer.world(handle);
    await rejects(() => peerWorld.getComponent(world.entity(1n), COUNTER), sdk.ValueError);
    await rejects(() => peerWorld.setComponent(peerWorld.entity(1n), COUNTER, { value: 8n }, initial.revision), sdk.ValueError);
    await world.setComponent(world.entity(1n), COUNTER, { value: (1n << 64n) - 1n }, initial.revision);
    check((await peerWorld.getComponent(peerWorld.entity(1n), COUNTER)).value.value === (1n << 64n) - 1n);
    const reader = await connect(READ_TOKEN), readWorld = await reader.world(1n);
    check(reader.capabilities.join() === "0" && reader.worldHandles.join() === "1");
    await rejects(() => reader.world(2n), sdk.ValueError);
    await rejects(() => readWorld.createEntity(), sdk.RemoteError, "forbidden");
    const cancelled = new AbortController(); cancelled.abort();
    await rejects(() => world.createEntity({ signal: cancelled.signal }), sdk.CancelledError);
    client.close(); client.close(); check(client.closed);
    await rejects(() => world.createEntity(), sdk.ClosedError);
    await rejects(() => client.world(handle), sdk.ClosedError);
    const replacement = await connect(), replacementWorld = await replacement.world(handle);
    await rejects(() => replacementWorld.getComponent(world.entity(1n), COUNTER), sdk.ValueError);
    await rejects(() => replacementWorld.removeComponent(replacementWorld.entity(1n), COUNTER, initial.revision), sdk.ValueError);
    return { checks };
  } finally { for (const client of clients) client.close(); }
}

/** Raw protocol attempts prove browser restrictions are enforced by the Rust server. */
export async function runBrowserRestrictions(sdk, cbor, url, tokens = [BROWSER_TOKEN, NATIVE_TOKEN]) {
  let checks = 0;
  for (const token of tokens) {
    const socket = url.startsWith("http") ? new (typeof window === "undefined" ? await import("../dist/nats.js") : await import("/sdk/nats.js")).NatsSocket(url,1048576,10000) : new WebSocket(url); socket.binaryType = "arraybuffer";
    const messages = [], waiters = [];
    const onMessage = event => {
      const envelope = cbor.decode(new Uint8Array(event.data));
      if (envelope[1] === 3n) return;
      const waiter = waiters.shift(); if (waiter) waiter(envelope); else messages.push(envelope);
    };
    socket.addEventListener("message", onMessage);
    let timer;
    try {
      await Promise.race([new Promise((resolve, reject) => {
        socket.addEventListener("open", resolve, { once: true }); socket.addEventListener("error", reject, { once: true });
      }), new Promise((_, reject) => { timer = setTimeout(() => reject(new Error("raw socket timeout")), 10000); })]);
      const request = async (id, world, operation, body) => {
        const reply = new Promise((resolve, reject) => {
          const next = envelope => { clearTimeout(deadline); resolve(envelope); };
          const deadline = setTimeout(() => reject(new Error("raw reply timeout")), 10000);
          const queued = messages.shift(); if (queued) next(queued); else waiters.push(next);
        });
        socket.send(cbor.encode([1n, 0n, id, world, operation, cbor.encode(body)])); return await reply;
      };
      const hello = await request(1n, [], 0n, [token, [1n], ["framework-value-cbor-v1"], new Uint8Array([0, 1, 3])]);
      const caps = cbor.decode(hello[5])[1];
      if (hello[1] !== 1n || caps.includes(3)) throw new Error("browser gained Execute"); checks++;
      for (const [index, operation] of [14n, 15n, 17n, 27n, 34n].entries()) {
        const response = await request(BigInt(index + 2), [1n], operation, []);
        const error = cbor.decode(response[5]);
        if (response[1] !== 2n || error[0] !== "forbidden") throw new Error(`raw browser operation ${operation} was not denied: ${error}`);
        checks++;
      }
    } finally { clearTimeout(timer); socket.removeEventListener("message", onMessage); socket.close(); }
    const client = await sdk.Client.connect(url, token, { capabilities: [0, 1, 3] });
    try { if (client.capabilities.includes(3)) throw new Error("SDK browser gained Execute"); checks++; }
    finally { client.close(); }
  }
  return { checks };
}
