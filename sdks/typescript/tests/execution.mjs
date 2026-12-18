import { READ_TOKEN } from "./online.mjs";
export const EXEC = "test:typescript-execution@1.0.0/";
export async function until(predicate, message = "execution fixture did not settle") {
  const end = Date.now() + 5000;
  while (!await predicate()) { if (Date.now() > end) throw new Error(message); await new Promise(resolve => setTimeout(resolve, 2)); }
}
export async function runInvocation(sdk, generated, url, token, handle) {
  let checks = 0;
  const check = (v, message = "invocation assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type, code) => {
    try { await action(); } catch (error) {
      check(error instanceof type, `expected ${type.name}, got ${error}`);
      if (code) check(error.code === code, `expected ${code}, got ${error.code}`); return error;
    }
    throw new Error(`expected ${type.name}`);
  };
  const schema = generated.test_typescript_execution_v1_0_0;
  const client = await sdk.Client.connect(url, token, { capabilities: [0, 1, 4, 5] }), clients = [client];
  let entity, world;
  try {
    world = await client.world(handle); entity = await world.createEntity();
    const fixture = new schema.fixture_worker.Client(world), node = new schema.node_worker.Client(world);
    check(await fixture.read() === 42n && await node.read() === 41n);
    check(await world.callable(EXEC + "fixture-worker").call("sum", [3n, 4n]) === 7n);
    const value = new schema.reading.Reading({ value: 9007199254740993n, owner: entity });
    const rustEcho = await fixture.echo(value), nodeEcho = await node.echo(value);
    check(rustEcho instanceof schema.reading.Reading && rustEcho.owner.scope === world.scope && rustEcho.value === value.value);
    check(nodeEcho instanceof schema.reading.Reading && nodeEcho.value === value.value + 1n);
    const count = await fixture.alias(new schema.count.Count({ value: (1n << 64n) - 1n }));
    check(count instanceof schema.count.Count && count.value === (1n << 64n) - 1n);
    check((await fixture.domain()).ok === false && (await node.domain()).value === "node-domain");
    check(await node.unit() === undefined);
    check(await node.nested() === 85n, "Node/fixture/nested Node dispatch must keep reading");
    const error = await rejects(() => node.fail(), sdk.RemoteError, "implementation_error");
    check(!error.message.includes("fixture-secret"));
    await rejects(() => fixture.sum(1, 2n), sdk.ValueError);
    await rejects(() => world.callable(EXEC + "node-worker", entity), sdk.ValueError);
    await rejects(() => world.callable(EXEC + "node-device"), sdk.ValueError);
    await rejects(() => world.callable("test:sdk@1.0.0/counter"), sdk.ValueError);
    await rejects(() => world.callable(EXEC + "node-worker").call("missing"), sdk.ValueError);
    await rejects(() => new generated.test_sdk_v1_0_0.worker.Client(world).input(1n), sdk.ValueError);
    const reader = await sdk.Client.connect(url, READ_TOKEN, { capabilities: [0, 5] }); clients.push(reader);
    const readWorld = await reader.world(1n);
    await rejects(() => new schema.fixture_worker.Client(readWorld).read(), sdk.RemoteError, "forbidden");
    const abort = new AbortController();
    const waiting = node.wait({ signal: abort.signal }); abort.abort();
    await rejects(() => waiting, sdk.CancelledError);
    await rejects(() => node.wait({ deadlineMs: 100, timeoutMs: 2000 }), sdk.RemoteError, "deadline_exceeded");
    check(await node.read() === 41n);
    return { checks };
  } finally {
    try { if (entity && !client.closed) await world.deleteEntity(entity); }
    finally { for (const connection of clients) connection.close(); }
  }
}
