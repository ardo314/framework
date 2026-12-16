// Fixture implementations and verification owned by the TypeScript SDK suite.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
export async function fixtureOwner(sdk, native, url, token) {
  const clients = [], watchers = [], tasks = [], registrations = new Map(), progress = new Map(), enabled = new Set(), seen = new Set(), failures = [];
  const payload = () => Uint8Array.from({ length: 2 * 1024 * 1024 }, (_, i) => i % 251);
  const track = work => { const task = work.catch(e => failures.push(e)); tasks.push(task); return task; };
  const abort = signal => new Promise(resolve => { if (signal.aborted) resolve(); else signal.addEventListener('abort', resolve, { once: true }); });
  const connect = async () => { const c = await sdk.Client.connect(url, token, { capabilities: [0, 1, 2, 3, 4, 5] }); clients.push(c); return c; };
  const plugin = await connect();
  const streamHandler = handle => async (ctx, method, args) => {
    if (method === 'progress') return progress.get(handle) ?? 0n;
    if (method === 'empty') return null;
    if (method === 'input' || method === 'nested-input') {
      let total = 0n;
      for await (const n of await ctx.streams.receiver(args[0])) {
        if (method === 'nested-input') for await (const child of await ctx.streams.receiver(n)) total += child;
        else total += n;
      }
      return total;
    }
    progress.set(handle, 0n);
    track((async () => {
      try {
        const sender = await ctx.streams.sender(1n);
        if (method === 'output' || method === 'failure') {
          for (let n = 0n; n < (method === 'failure' ? 1n : 32n); n++) { await sender.send(method === 'failure' ? 42n : n); progress.set(handle, progress.get(handle) + 1n); }
          if (method === 'failure') await sender.fail('fixture_failed'); else await sender.close();
        } else if (method === 'duplex' || method === 'relay') {
          for await (const n of await ctx.streams.receiver(args[0])) await sender.send(method === 'relay' ? n : n * 2n);
          await sender.close();
        } else if (method === 'nested-output') {
          await sender.send(2n); await sender.close(); const child = await ctx.streams.sender(2n); await child.send(99n); await child.close();
        } else throw Error('unknown fixture stream method');
      } catch (e) { if (!ctx.signal.aborted && ctx.streams.reason === undefined) throw e; }
    })());
    return 1n;
  };
  const watchReady = (client, world, handle, always = false) => {
    const watcher = world.observeLifecycle(); watchers.push(watcher);
    track((async () => { for await (const status of watcher) if ((always || enabled.has(handle)) && status.state === sdk.WorldState.Running && !client.closed) {
      try { await native.ready(world); } catch (e) { if (!client.closed && !(e instanceof sdk.RemoteError && e.code === 'stale_lifecycle')) throw e; }
    } })());
  };
  const worlds = new Map();
  for (const handle of [1n, 2n]) {
    const world = await plugin.world(handle); worlds.set(handle, world);
    const entity = await world.createEntity(); assert.equal(entity.id, 1n);
    await world.setComponent(entity, 'test:sdk@1.0.0/counter', { value: 42n });
    await world.attachBehaviour(entity, 'test:typescript-world@1.0.0/marker');
    await world.attachBehaviour(entity, 'test:typescript-world@1.0.0/owned-marker');
    const bytes = payload(), sha256 = new Uint8Array(createHash('sha256').update(bytes).digest());
    const deadline = performance.now() + 5000;
    while (true) {
      try { await world.blobs.upload((async function* () { for (let i = 0; i < bytes.length; i += 65536) yield bytes.subarray(i, i + 65536); })(), { length: BigInt(bytes.length), sha256 }); break; }
      catch (e) { if (!(e instanceof sdk.HttpError && e.status === 429) || performance.now() >= deadline) throw e; await new Promise(r => setTimeout(r, 10)); }
    }
    const register = async (concrete, handler, streaming = false) => {
      await world.declareService(concrete);
      return await (streaming ? native.registerStreaming : native.register)(world, concrete, handler);
    };
    await register('test:typescript-conformance@1.0.0/checker', async (ctx, method, args) => {
      assert.equal(method, 'verify'); const asset = args[0], fields = asset.value;
      assert.deepEqual((await ctx.world.getComponent(fields.entity, 'test:typescript-conformance@1.0.0/asset-state')).value, { content: fields.content, edition: fields.edition });
      await ctx.world.setComponent(fields.entity, 'test:typescript-conformance@1.0.0/verified', { edition: fields.edition }); return asset;
    });
    await register('test:typescript-transfers@1.0.0/fixture-worker', async (ctx, method, args) => {
      if (method === 'echo' || method === 'nominal') return args[0];
      if (method === 'large') return payload();
      if (method === 'relay') return await ctx.world.callable('test:typescript-transfers@1.0.0/node-worker').call('echo', args);
      if (method === 'wait') { await abort(ctx.signal); throw Error('cancelled'); }
      throw Error(method);
    });
    registrations.set(handle, await register('test:typescript-streams@1.0.0/worker', streamHandler(handle), true));
    await register('test:typescript-world@1.0.0/owned', () => 42n);
    await native.register(world, 'test:typescript-world@1.0.0/owned-marker', () => 42n);
    await register('test:typescript-execution@1.0.0/fixture-worker', async (ctx, method, args) => {
      if (method === 'read') return 42n;
      if (method === 'echo' || method === 'alias') return args[0];
      if (method === 'sum') return args[0] + args[1];
      if (method === 'domain') return new sdk.Result(false, 'fixture-domain');
      if (method === 'unit') return [];
      if (method === 'nested') return await ctx.world.callable('test:typescript-execution@1.0.0/nested-worker').call('read');
      if (method === 'wait' || method === 'hold') { await abort(ctx.signal); throw Error('cancelled'); }
      throw Error(method);
    });
    await register('test:typescript-events@1.0.0/fixture-emitter', async (ctx, method, args) => {
      assert.equal(method, 'emit'); await native.publish(ctx.world.callable('test:typescript-events@1.0.0/fixture-emitter').event('tick', 'test:typescript-events@1.0.0/base'), args[0]); return [];
    });
    await world.declareService('test:typescript-events@1.0.0/node-emitter');
    const feed = await world.callable('test:typescript-events@1.0.0/node-emitter').event('tick', 'test:typescript-events@1.0.0/base').subscribe(); watchers.push(feed);
    track((async () => { for await (const event of feed) if (event.payload === (1n << 64n) - 1n) seen.add(handle); })());
    if (handle === 1n) await native.ready(world);
    else await native.reportLifecycle(world, await world.lifecycle(), sdk.PluginState.Failed, 'fixture failure');
    watchReady(plugin, world, handle);
  }
  return {
    enable(handle) { enabled.add(BigInt(handle)); },
    async transfers(handle) {
      const world = worlds.get(BigInt(handle)), expected = payload();
      for (const method of ['echo', 'relay']) assert.deepEqual(await world.callable('test:typescript-transfers@1.0.0/node-worker').call(method, [expected]), expected);
    },
    async streams(action, handle) {
      handle = BigInt(handle); const world = worlds.get(handle);
      if (action === 'stream-unregister') await registrations.get(handle).unregister();
      else if (action === 'stream-register') {
        const client = await connect(), view = await client.world(handle);
        registrations.set(handle, await native.registerStreaming(view, 'test:typescript-streams@1.0.0/worker', streamHandler(handle)));
        await native.ready(view); watchReady(client, view, handle, true);
      } else if (action === 'stream-node-verify') {
        for (const [method, expected] of [['duplex', 552n], ['nested', 576n], ['self', 576n]]) {
          const call = world.callable('test:typescript-streams@1.0.0/node-worker').start(method, [1n]), scope = await call.streams();
          assert.equal(await call.result, 1n); const sender = await scope.sender(1n), receiver = await scope.receiver(1n);
          const producing = (async () => { for (let n = 0n; n < 24n; n++) await sender.send(n); await sender.close(); })();
          void producing.catch(() => {});
          let total = 0n; try { for await (const n of receiver) total += n; await producing; assert.equal(await scope.ended(), 'completed'); } finally { await call.cancel(); await Promise.allSettled([producing]); }
          assert.equal(total, expected);
        }
      } else throw Error(action);
    },
    async verify() {
      for (const world of worlds.values()) assert.deepEqual((await world.getComponent(world.entity(1n), 'test:sdk@1.0.0/counter')).value, { value: (1n << 64n) - 1n });
      const deadline = performance.now() + 5000;
      while (seen.size !== 2) { if (performance.now() > deadline) throw Error('fixture did not observe events in both worlds'); await new Promise(r => setTimeout(r, 10)); }
      assert.deepEqual(failures, []);
    },
    async close() { await Promise.all(watchers.map(w => w.close())); clients.forEach(c => c.close()); await Promise.all(tasks); assert.deepEqual(failures, []); },
  };
}
