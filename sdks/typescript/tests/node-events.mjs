// Independent native owner controlled by the shared Node/browser subscriber acceptance.
export async function startEventOwner(sdk, native, generated, url, token, handle) {
  const schema = generated.test_typescript_events_v1_0_0, Count = generated.test_sdk_v1_0_0.count.Count;
  const connections = [], registrations = []; let serviceWorld, serviceRegistration;
  const connect = async () => {
    const client = await sdk.Client.connect(url, token, { capabilities: [0, 1, 3, 4] }); connections.push(client); return await client.world(handle);
  };
  const world = await connect(); serviceWorld = world;
  await world.declareService(schema.node_emitter.TYPE_ID);
  const entity = await world.createEntity(); await world.attachBehaviour(entity, schema.device.TYPE_ID);
  serviceRegistration = await native.register(world, schema.node_emitter.CONTRACT, {}); registrations.push(serviceRegistration);
  registrations.push(await native.register(world, schema.device.CONTRACT, {}));
  const source = (view = serviceWorld) => schema.node_emitter.Events.Changed.source(view, schema.node_emitter.TYPE_ID);
  const publication = async (value, view = serviceWorld) => native.publish(source(view), new schema.reading.Reading({ value: BigInt(value), owner: view.entity(entity.id) }));
  const waitReady = async () => {
    const deadline = performance.now() + 5000;
    while (!(await world.instances()).reports.every(r => r.status === sdk.PluginState.Ready)) {
      if (performance.now() > deadline) throw new Error("fixture readiness timed out"); await new Promise(resolve => setTimeout(resolve, 10));
    }
  };
  return {
    async control(action, value = "1") {
      try {
        switch (action) {
          case "info": return { entity: entity.id.toString() };
          case "start": await world.lifecycle(sdk.LifecycleAction.Start); await native.ready(serviceWorld); await waitReady(); break;
          case "pause": await world.lifecycle(sdk.LifecycleAction.Pause); break;
          case "resume": await world.lifecycle(sdk.LifecycleAction.Start); break;
          case "ready": await native.ready(serviceWorld); break;
          case "fail": await native.reportLifecycle(serviceWorld, await serviceWorld.lifecycle(), sdk.PluginState.Failed, "event fixture"); break;
          case "stop": await world.lifecycle(sdk.LifecycleAction.Stop); break;
          case "publish": await publication(value); break;
          case "oldPublish": await publication(value, world); break;
          case "device": await native.publish(schema.base.Events.Changed.source(world, schema.device.TYPE_ID, entity),
            new schema.reading.Reading({ value: BigInt(value), owner: entity })); break;
          case "counted": await native.publish(schema.base.Events.Counted.source(serviceWorld, schema.node_emitter.TYPE_ID), new Count({ value: BigInt(value) })); break;
          case "tick": await native.publish(schema.base.Events.Tick.source(serviceWorld, schema.node_emitter.TYPE_ID), BigInt(value)); break;
          case "bytes": await native.publish(schema.base.Events.Bytes.source(serviceWorld, schema.node_emitter.TYPE_ID), new Uint8Array(Number(value))); break;
          case "unregister": await serviceRegistration.unregister(); break;
          case "disconnect": {
            connections.at(-1).close(); const deadline = performance.now() + 5000;
            while ((await world.instances()).services.find(s => s.typeId === schema.node_emitter.TYPE_ID)?.availability !== sdk.Availability.Unavailable) {
              if (performance.now() > deadline) throw new Error("owner disconnect timed out"); await new Promise(resolve => setTimeout(resolve, 10));
            }
            break;
          }
          case "replace": serviceWorld = await connect(); serviceRegistration = await native.register(serviceWorld, schema.node_emitter.CONTRACT, {});
            registrations.push(serviceRegistration); await native.ready(serviceWorld); break;
          case "remove": await serviceRegistration.unregister(); await world.removeService(schema.node_emitter.TYPE_ID); break;
          case "declare": await world.declareService(schema.node_emitter.TYPE_ID); break;
          default: throw new Error("unknown event-owner control");
        }
        return { ok: true };
      } catch (error) {
        if (error instanceof sdk.RemoteError) return { error: error.code };
        if (error instanceof sdk.ValueError) return { invalid: true };
        throw error;
      }
    },
    async close() {
      for (const registration of registrations) await registration.unregister().catch(() => {});
      await world.lifecycle(sdk.LifecycleAction.Stop).catch(() => {});
      await world.deleteEntity(entity).catch(() => {});
      for (const client of connections) client.close();
    },
  };
}
