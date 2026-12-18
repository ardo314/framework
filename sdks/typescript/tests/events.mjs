export async function runEvents(sdk, generated, clone, stale, url, token, handle, control) {
  let checks = 0;
  const check = (v, message = "application event assertion failed") => { checks++; if (!v) throw new Error(message); };
  const rejects = async (action, type) => { try { await action(); } catch (error) { check(error instanceof type, `expected ${type.name}, got ${error}`); return; } throw new Error(`expected ${type.name}`); };
  const next = async feed => {
    let timer; try { const result = await Promise.race([feed.next(), new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error("event timed out")), 5000);
    })]); check(!result.done); return result.value; } finally { clearTimeout(timer); }
  };
  const client = await sdk.Client.connect(url, token, { capabilities: [0, 1, 5] }), feeds = [];
  const schema = generated.test_typescript_events_v1_0_0, copied = clone.test_typescript_events_v1_0_0;
  const track = async source => { const feed = await source.subscribe(); feeds.push(feed); return feed; };
  try {
    const world = await client.world(handle), other = await client.world(handle === 1n ? 2n : 1n);
    const concrete = schema.node_emitter.TYPE_ID, { entity } = await control("info");
    const source = schema.base.Events.Changed.source(world, concrete);
    check(source.contract === schema.base.TYPE_ID && source.name === "changed" && Object.isFrozen(source));
    check(!("publish" in source) && !("publish" in sdk));
    await rejects(() => world.callable(concrete).event("read"), sdk.ValueError);
    await rejects(() => world.callable(concrete).event("tick", schema.unrelated.TYPE_ID), sdk.ValueError);
    await rejects(() => schema.base.Events.Tick.source(world, "test:typescript-execution@1.0.0/scheduler"), sdk.ValueError);
    await rejects(() => schema.base.Events.Tick.source(world, schema.device.TYPE_ID, other.entity(BigInt(entity))), sdk.ValueError);
    await rejects(() => stale.test_typescript_events_v1_0_0.base.Events.Tick.source(world, concrete), sdk.ValueError);
    await rejects(() => schema.base.Events.Tick.source(world, schema.device.TYPE_ID, world.entity((1n << 64n) - 1n)).subscribe(), sdk.RemoteError);
    check((await control("publish")).error === "world_inactive");
    await control("start"); await control("publish", "12"); // Live-only: no subscriber exists yet.
    const typed = await track(source), inherited = await track(schema.diamond.Events.Changed.source(world, concrete));
    const copy = await track(copied.node_emitter.Events.Changed.source(world, concrete));
    const dynamic = await track(world.callable(concrete).event("changed"));
    check(typed.sequence === 0n && typed.current === null && typed.active);
    await control("publish", "18446744073709551615");
    let event = await next(typed);
    check(event.sequence === 1n && event.payload instanceof schema.reading.Reading && event.payload.value === (1n << 64n) - 1n);
    check(event.payload.owner.id === BigInt(entity) && event.payload.owner.scope === world.scope && typed.current === null);
    check((await next(inherited)).payload instanceof schema.reading.Reading);
    const copiedEvent = await next(copy); check(copiedEvent.payload instanceof copied.reading.Reading && !(copiedEvent.payload instanceof schema.reading.Reading));
    const raw = await next(dynamic); check(raw.payload instanceof sdk.Named && raw.payload.value.value === (1n << 64n) - 1n);
    await inherited.close(); await copy.close(); await dynamic.close();
    const tick = await track(schema.base.Events.Tick.source(world, concrete));
    await control("tick", "18446744073709551615"); check((await next(tick)).payload === (1n << 64n) - 1n); await tick.close();
    await control("publish", "18446744073709551615"); event = await next(typed);
    check(event.sequence === 2n, "identical event payloads still advance sequence");
    const counted = await track(schema.base.Events.Counted.source(world, concrete));
    await control("counted", "9007199254740993");
    event = await next(counted); check(event.payload instanceof generated.test_sdk_v1_0_0.count.Count && event.payload.value === 9007199254740993n); await counted.close();
    const device = await track(schema.base.Events.Changed.source(world, schema.device.TYPE_ID, world.entity(BigInt(entity))));
    await control("device", "17"); check((await next(device)).payload.value === 17n); await device.close();
    const fixture = await track(schema.diamond.Events.Tick.source(world, schema.fixture_emitter.TYPE_ID));
    await new schema.fixture_emitter.Client(world).emit(99n); check((await next(fixture)).payload === 99n); await fixture.close();
    check(!!(await control("bytes", "20000")).error, "host event payload limit remains authoritative");
    check((await control("bytes", "300000")).invalid === true, "local publication also bounds event payloads");
    await control("pause"); check((await control("publish")).error === "world_inactive");
    await control("resume"); check((await control("publish")).error === "plugin_not_ready");
    await control("ready"); await control("publish", "23"); check((await next(typed)).sequence === 3n);
    await control("fail"); check((await control("publish")).error === "plugin_not_ready"); await control("ready");
    await world.refreshSchemas(); await control("unregister"); check(!!(await control("publish")).error && typed.active);
    await control("replace"); check(!!(await control("oldPublish")).error);
    await control("publish", "31"); event = await next(typed); check(event.sequence === 4n && event.payload.value === 31n);
    await control("remove"); check(typed.active); await rejects(() => source.subscribe(), sdk.RemoteError);
    await control("declare"); await control("replace"); await control("publish", "41");
    check((await next(typed)).payload.value === 41n, "existing event subscriptions follow a restored address");
    await control("disconnect"); check(typed.active); await control("replace"); await control("publish", "42");
    check((await next(typed)).sequence === 6n, "owner disconnect does not end a live address subscription");
    await typed.close(); await control("publish", "43");
    const fresh = await track(source); check(fresh.sequence === 0n);
    await control("publish", "47"); event = await next(fresh); check(event.sequence === 1n && event.payload.value === 47n, "no event replay after resubscribe");
    const lost = rejects(() => fresh.next(), sdk.ClosedError); client.close(); await lost;
    check(!fresh.active && fresh.error instanceof sdk.ClosedError);
    await control("stop"); check((await control("publish")).error === "world_inactive");
    return { checks };
  } finally { for (const feed of feeds) await feed.close().catch(() => {}); client.close(); }
}
