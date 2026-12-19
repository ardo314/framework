import { runPlugin, register, registerStreaming, ready, reportLifecycle, publish } from "@framework/world-sdk/node";
import type { StreamHandler } from "@framework/world-sdk/node";
import { PluginState, Result, Stream } from "@framework/world-sdk";
import type { World } from "@framework/world-sdk";
import { test_typescript_execution_v1_0_0 as schema, test_sdk_v1_0_0 as sdk, test_typescript_events_v1_0_0 as events } from "./generated.js";
declare const world: World;
const implementation: schema.node_worker.Implementation = {
  read: () => 1n, echo: (_context, value) => value, alias: (_context, value) => value,
  sum: (_context, left, right) => left + right, domain: () => new Result<bigint, string>(false, "domain"),
  fail: () => { throw Error("failed"); }, wait: () => 1n, hold: () => 1n, nested: () => 1n, unit: () => {},
};
const registration = await register(world, schema.node_worker.CONTRACT, implementation);
await ready(world);
await reportLifecycle(world, await world.lifecycle(), PluginState.Failed, "diagnostic");
const client = new schema.node_worker.Client(world);
const value: schema.reading.Reading = await client.echo(new schema.reading.Reading({ value: 1n, owner: world.entity(1n) }));
const unit: void = await client.unit();
await registration.unregister();
// @ts-expect-error typed implementation results retain exact integer mapping
await register(world, schema.node_worker.CONTRACT, { ...implementation, read: () => 1 });
// @ts-expect-error all inherited methods are required
await register(world, schema.node_worker.CONTRACT, { read: () => 1n });
// @ts-expect-error generated clients validate arguments statically
await client.sum(1, 2n);
// @ts-expect-error stream handles are unavailable in ordinary clients
await new sdk.worker.Client(world).input(1n);
// @ts-expect-error empty systems require empty implementation objects
await register(world, schema.scheduler.CONTRACT, { arbitrary: () => 1 });
void [value, unit];
const source = events.node_emitter.Events.Changed.source(world, events.node_emitter.TYPE_ID);
await publish(source, new events.reading.Reading({ value: 1n, owner: world.entity(1n) }));
// @ts-expect-error payloads retain the generated nominal class
await publish(source, { value: 1n, owner: world.entity(1n) });
// @ts-expect-error payload inference cannot widen the typed event source
await publish(events.base.Events.Tick.source(world, events.node_emitter.TYPE_ID), "wrong");
const streaming: StreamHandler = async (context, method, args) => {
  if (!context.streams) return 0n;
  if (method === "input") {
    const id = args[0]; if (typeof id !== "bigint") throw Error("expected handle");
    let sum = 0n;
    for await (const item of await context.streams.receiver(id)) {
      if (typeof item !== "bigint") throw Error("expected integer"); sum += item;
    }
    return sum;
  }
  return 1n;
};
await registerStreaming(world, "test:typescript-streams@1.0.0/node-worker", streaming);
// @ts-expect-error generated stream implementation contracts are not accepted by the dynamic registration API
await registerStreaming(world, schema.node_worker.CONTRACT, streaming);

import { test_typescript_streams_v1_0_0 as streams } from "./generated.js";
const typedStreaming: streams.node_worker.Implementation = {
  input: async (context, data) => {
    let total = 0n;
    for await (const value of await context.streams.receiver(data)) total += value;
    return total;
  },
  output: () => new Stream<bigint>(1n), failure: () => new Stream<bigint>(1n),
  duplex: (_context, _data) => new Stream<bigint>(1n),
  nestedInput: () => 1n,
  nestedOutput: () => new Stream<Stream<bigint>>(1n),
  relay: (context, data) => {
    void context.streams.receiver(data).then(async receiver => {
      for await (const item of receiver) { const n: bigint = item.value; void n; }
    });
    return new Stream<streams.reading.Reading>(1n);
  },
  progress: () => 0n, empty: () => null,
  nested: () => new Stream<bigint>(1n), self: () => new Stream<bigint>(1n),
};
await registerStreaming(world, streams.node_worker.CONTRACT, typedStreaming);
// @ts-expect-error generated implementation results preserve stream element types
await registerStreaming(world, streams.node_worker.CONTRACT, { ...typedStreaming, output: () => new Stream<string>(1n) });

// Binding requires every handler and preserves the generated context and result types.
const bound = schema.node_worker.bind(implementation);
void runPlugin(bound, streams.node_worker.bind(typedStreaming));
// @ts-expect-error inherited handlers are mandatory
schema.node_worker.bind({ read: () => 1n });
// @ts-expect-error incorrect handler result
schema.node_worker.bind({ ...implementation, read: () => "wrong" });
// @ts-expect-error behaviour clients require an entity
new schema.node_device.Client(world);

import { zivid_camera, linked, PACKAGE_ID } from "@examples/zivid";
import { color2d } from "@examples/camera";
import { position3 } from "@examples/geometry";
import { millimetres } from "@examples/units";
import { sample } from "@examples/spatial";
const packageImpl: zivid_camera.Implementation = {
  getColor2d: context => new Uint8Array(Number(context.entity.id)),
  getZividFrame: () => new Uint8Array(),
};
void zivid_camera.bind(packageImpl);
const sameContract: typeof zivid_camera = linked.examples_zivid_v1_0_0.zivid_camera;
const sameInterface: typeof color2d = linked.examples_camera_v1_0_0.color2d;
const coordinate = new millimetres.Millimetres({ value: 1 });
const position: sample.Value["position"] = new position3.Position3({ x: coordinate, y: coordinate, z: coordinate });
void [sameContract, sameInterface, PACKAGE_ID, position];
// @ts-expect-error the root package exports inherited handlers with exact result types
zivid_camera.bind({ ...packageImpl, getColor2d: () => "not bytes" });
