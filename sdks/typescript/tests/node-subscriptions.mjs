// Native registration/reporting drives independently subscribed state without erasing declarations.
export async function runNativeSubscriptions(sdk, native, url, token) {
  let checks = 0;
  const check = (v, message = "native observation assertion failed") => { checks++; if (!v) throw new Error(message); };
  const owner = await sdk.Client.connect(url, token, { capabilities: [0, 1, 3, 4] });
  const observer = await sdk.Client.connect(url, token, { capabilities: [0] });
  const world = await owner.world(1n), readWorld = await observer.world(1n);
  const concrete = "test:typescript-execution@1.0.0/node-device";
  const entity = await world.createEntity(); let instances, query;
  const next = async predicate => {
    let timer;
    try { return await Promise.race([(async () => {
      while (true) {
        const change = await instances.next();
        if (change.done) throw new Error("instance observation ended unexpectedly");
        if (predicate(change.value.snapshot)) return change.value.snapshot;
      }
    })(), new Promise((_, reject) => { timer = setTimeout(() => reject(new Error("native observation timed out")), 5000); })]); }
    finally { clearTimeout(timer); }
  };
  const available = (snapshot, state) => snapshot.behaviours.some(b => b.address.entity.id === entity.id && b.availability === state);
  try {
    await world.attachBehaviour(entity, concrete);
    instances = await readWorld.subscribeInstances();
    query = await readWorld.subscribeQuery({ filter: { entities: [readWorld.entity(entity.id)], all: [sdk.Presence.behaviour(concrete)] } });
    check(available(instances.current, sdk.Availability.Unavailable)); check(query.current.rows.length === 1);
    const registration = await native.register(world, concrete, () => 0n);
    check(available(await next(s => available(s, sdk.Availability.Available)), sdk.Availability.Available));
    check(instances.active);
    await world.lifecycle(sdk.LifecycleAction.Start); await native.ready(world);
    const ready = await next(s => s.reports.length >= 2 && s.reports.every(r => r.status === sdk.PluginState.Ready));
    check(ready.reports.length >= 2);
    await native.reportLifecycle(world, await world.lifecycle(), sdk.PluginState.Failed, "observation fixture");
    check((await next(s => s.reports.some(r => r.message === "observation fixture"))).reports.some(r => r.status === sdk.PluginState.Failed));
    await registration.unregister();
    check(available(await next(s => available(s, sdk.Availability.Unavailable)), sdk.Availability.Unavailable));
    check(query.active && query.sequence === 0n && query.current.rows.length === 1, "unregistration preserves structural membership");
    check(await query.close());
    await instances.close();
    instances = await readWorld.subscribeInstances();
    // A replacement session owns execution; the observation remains on the original reader.
    const replacement = await sdk.Client.connect(url, token, { capabilities: [0, 3] });
    try {
      await native.register(await replacement.world(1n), concrete, () => 0n);
      await next(s => available(s, sdk.Availability.Available)); replacement.close();
      check(available(await next(s => available(s, sdk.Availability.Unavailable)), sdk.Availability.Unavailable));
      check(instances.current.behaviours.some(b => b.address.entity.scope === readWorld.scope));
    } finally { replacement.close(); }
    await world.lifecycle(sdk.LifecycleAction.Stop);
    return { checks };
  } finally {
    await query?.close().catch(() => {}); await instances?.close().catch(() => {});
    owner.close(); observer.close();
    const cleanup = await sdk.Client.connect(url, token);
    try { await (await cleanup.world(1n)).deleteEntity((await cleanup.world(1n)).entity(entity.id)); }
    finally { cleanup.close(); }
  }
}
