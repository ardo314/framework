// Node and browser clients against the Rust durable store and fixture uploads.
export async function runBlobs(sdk, generated, url, token, handle) {
  let checks = 0;
  const check = (v, message = "blob acceptance failed") => { checks++; if (!v) throw Error(message); };
  const rejects = async (action, type, status) => { try { await action(); } catch (error) {
    check(error instanceof type, `expected ${type.name}, got ${error}${error instanceof sdk.HttpError ? ` (HTTP ${error.status})` : ""}`); if (status !== undefined) check(error.status === status); return;
  } throw Error(`expected ${type.name}`); };
  const clients = [], controller = new AbortController();
  const hash = async data => new Uint8Array(await crypto.subtle.digest("SHA-256", new Uint8Array(data).buffer));
  const same = (a, b) => a.length === b.length && a.every((v, i) => v === b[i]);
  const retryBusy = async action => {
    const deadline = performance.now() + 5000;
    while (true) {
      try { return await action(); }
      catch (error) {
        // Checkpoints can reserve blob storage. Callers must supply a safe,
        // repeatable fixture action and recreate any consumed iterator.
        if (!(error instanceof sdk.HttpError && error.status === 429) || performance.now() >= deadline) throw error;
        await new Promise(resolve => setTimeout(resolve, 10));
      }
    }
  };
  const readRange = (view, ...args) => retryBusy(() => view.blobs.readRange(...args));
  const consume = create => retryBusy(async () => { const result = []; for await (const chunk of create()) result.push(chunk); return result; });
  try {
    const client = await sdk.Client.connect(url, token, { capabilities: [0, 1], maxTransfers: 2 }); clients.push(client);
    const world = await client.world(handle), other = await client.world(handle === 1n ? 2n : 1n);
    const seeded = Uint8Array.from({ length: 2 * 1024 * 1024 }, (_, i) => i % 251), seed = new sdk.Blob(world.scope, await hash(seeded));
    const ranges = await consume(() => world.blobs.read(seed)); check(ranges.length === 32 && ranges.every(c => c.length === 65536));
    check(ranges.every((c, i) => same(c, seeded.subarray(i * 65536, (i + 1) * 65536))), "fixture upload content");
    const source = Array.from({ length: 33 }, (_, i) => new Uint8Array(65536).fill((i + Number(handle)) % 256));
    const payload = new Uint8Array(33 * 65536); source.forEach((v, i) => payload.set(v, i * 65536)); let produced = 0;
    async function* chunks() { for (const chunk of source) { await world.lifecycle(); produced++; yield chunk; } }
    const digest = await hash(payload);
    const blob = await retryBusy(() => {
      produced = 0;
      return world.blobs.upload(chunks(), { length: BigInt(payload.length), sha256: digest });
    });
    check(produced === 33 && blob instanceof sdk.Blob && blob.scope === world.scope && same(blob.key, await hash(payload)));
    const partial = await readRange(world, blob, 65530n, 20);
    check(partial.offset === 65530n && partial.total === BigInt(payload.length) && same(partial.data, payload.slice(65530, 65550)));
    const tail = await readRange(world, blob, BigInt(payload.length - 3)); check(same(tail.data, payload.slice(-3)));
    const read = await consume(() => world.blobs.read(blob)); check(read.length === 33 && read.every(c => c.length <= 65536));
    check(read.every((c, i) => same(c, source[i])));
    await rejects(() => readRange(other, blob, 0n), sdk.ValueError);
    await rejects(() => readRange(other, new sdk.Blob(other.scope, blob.key), 0n), sdk.HttpError, 404);
    await rejects(() => readRange(world, blob, BigInt(payload.length)), sdk.HttpError, 416);
    await rejects(() => readRange(world, blob, -1n), sdk.ValueError);
    await rejects(() => readRange(world, blob, 0n, 65537), sdk.ValueError);
    await rejects(() => readRange(world, new sdk.Blob(world.scope, new Uint8Array(31)), 0n), sdk.ValueError);
    // Blob references retain ordinary generated component behavior and survive the creating session.
    const entity = await world.createEntity();
    const value = new generated.test_sdk_v1_0_0.references.Value({ owner: entity, content: blob }); await value.set(world, entity);
    const snapshot = await generated.test_sdk_v1_0_0.references.Value.get(world, entity);
    check(snapshot.value.content instanceof sdk.Blob && same(snapshot.value.content.key, blob.key));
    const fresh = await sdk.Client.connect(url, token); clients.push(fresh); const rebound = await fresh.world(handle);
    await rejects(() => readRange(rebound, blob, 0n), sdk.ValueError);
    check((await readRange(rebound, new sdk.Blob(rebound.scope, blob.key), 0n, 1)).data[0] === Number(handle));
    const temporary = await sdk.Client.connect(url, token); clients.push(temporary); const temporaryWorld = await temporary.world(handle);
    const durable = await retryBusy(() => temporaryWorld.blobs.uploadBytes(Uint8Array.of(71, Number(handle), 19))); temporary.close();
    check((await readRange(world, new sdk.Blob(world.scope, durable.key), 0n, 3)).data[0] === 71, "completed content outlives its uploading session");
    const empty = await retryBusy(() => world.blobs.uploadBytes(new Uint8Array())); check((await consume(() => world.blobs.read(empty))).length === 0);
    const legacy = await sdk.Client.connect(url, token, { httpTransfers: false }); clients.push(legacy);
    await rejects(async () => (await legacy.world(handle)).blobs.uploadBytes(new Uint8Array()), sdk.ValueError);
    const readonly = await sdk.Client.connect(url, "typescript-conformance-read-credential-00000001", { capabilities: [0] }); clients.push(readonly);
    await rejects(async () => (await readonly.world(1n)).blobs.uploadBytes(Uint8Array.of(1)), sdk.HttpError, 403);
    const idle = async () => { const deadline = performance.now() + 5000; while (true) {
      try { await readRange(world, seed, 0n, 1); return; } catch (error) {
        if (!(error instanceof sdk.HttpError && error.status === 429)) throw error;
        if (performance.now() > deadline) throw Error("blob staging did not retire"); await new Promise(resolve => setTimeout(resolve, 10));
      }
    } };
    async function* wrong() { yield Uint8Array.of(1, 2, 3); }
    // Neither malformed fixture can commit content. A checkpoint's temporary
    // admission rejection must not mask the client-side validation assertion.
    await rejects(() => retryBusy(() => world.blobs.upload(wrong(), { length: 3n, sha256: new Uint8Array(32) })), sdk.ValueError); await idle();
    async function* oversized() { yield new Uint8Array(65537); }
    await rejects(() => retryBusy(() => world.blobs.upload(oversized(), { length: 65537n, sha256: new Uint8Array(32) })), sdk.ValueError); await idle();
    let returned = false;
    // Wait for the producer to be admitted, or for the request to reject.
    // Retry only busy admission; a fresh iterator is constructed each time.
    const startStalledUpload = (view, options = {}) => retryBusy(async () => {
      let entered;
      const started = new Promise(resolve => { entered = resolve; });
      const stalled = {
        [Symbol.asyncIterator]() { return this; },
        next() { entered(); return new Promise(() => {}); },
        async return() { returned = true; return { done: true }; },
      };
      const upload = view.blobs.upload(stalled, { length: 1n, sha256: new Uint8Array(32), ...options });
      await Promise.race([started, upload]);
      return { upload };
    });
    const { upload: cancelled } = await startStalledUpload(world, { signal: controller.signal });
    await world.lifecycle(); controller.abort(); await rejects(() => cancelled, sdk.CancelledError); check(returned); await idle();
    const abandonedClient = await sdk.Client.connect(url, token); clients.push(abandonedClient); const abandonedWorld = await abandonedClient.world(handle);
    const { upload: disconnected } = await startStalledUpload(abandonedWorld);
    abandonedClient.close(); await rejects(() => disconnected, sdk.ClosedError); await idle();
    // Early iteration return performs no speculative next range request or retained HTTP I/O.
    let iterator; const first = await retryBusy(async () => { iterator = world.blobs.read(blob); return await iterator.next(); }); check(!first.done); check((await iterator.return()).done); await idle();
    await world.deleteEntity(entity);
    return { checks };
  } catch (error) {
    // Playwright's browser error serialization omits custom error properties.
    if (error instanceof sdk.HttpError) throw Error(`blob fixture rejected (HTTP ${error.status})`, { cause: error });
    throw error;
  } finally { controller.abort(); clients.forEach(c => c.close()); }
}
