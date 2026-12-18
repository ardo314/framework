import { Some, Result, Scope, Stream, Blob, ValueCodec, CallValueCodec } from "@framework/world-sdk";
import type { World } from "@framework/world-sdk";
import { SCHEMAS, test_bindings_v1_0_0 as schema, test_typescript_v1_0_0 as names,
  test_sdk_v1_0_0 as live, test_typescript_world_v1_0_0 as worldSchema, test_typescript_events_v1_0_0 as eventSchema } from "./generated.js";

const point = new schema.point.Point({ x: 1.0, y: 2.0 });
const payload = new schema.payload.Payload({ value: { case: "sample", value: point } });
if (payload.value.case === "sample") { const x: number = payload.value.value.x; void x; }
const count = new names.value.Value2({ value: 7n });
const tuple = new names.annotations.Annotations({ empty: [], single: [7], packed: new Uint8Array([0, 255]) });
const codec = new ValueCodec(SCHEMAS, new Scope(1n));
const encoded: Uint8Array = point.encode(codec);
const decoded: schema.point.Point = schema.point.Point.decode(codec, encoded);
const flags = new schema.features.Features({ value: new Set(["read", "write"]) });
const mode = new schema.mode.Mode({ value: "on" });
void [count, tuple, decoded, flags, mode, new Some(point), new Result(true, point)];

// @ts-expect-error distinct schema classes remain nominal even with identical fields
const foreign: names.point.Point = new names.point_copy.PointCopy({ x: 1, y: 2 });
// @ts-expect-error u64 values are bigint
new names.value.Value2({ value: 7 });
// @ts-expect-error variant tags and payloads are correlated
new schema.payload.Payload({ value: { case: "sample", value: "wrong" } });
// @ts-expect-error invalid enum case
new schema.mode.Mode({ value: "missing" });
// @ts-expect-error flag sets retain literal schema cases
new schema.features.Features({ value: new Set(["missing"]) });
// @ts-expect-error field readonly applies to generated values
point.x = 2;
// @ts-expect-error stream handles are unavailable through the ordinary generated value API
new schema.readings.Readings({ value: 1n });
// @ts-expect-error empty components require an object
new names.empty.Value(1);
void foreign;

declare const world: World;
const entity = world.entity(1n), counter = new live.counter.Value({ value: 7n });
const component = await live.counter.Value.get(world, entity);
const typed: live.counter.Value | null = component.value;
await counter.set(world, entity, component.revision);
await world.setComponent(entity, live.counter.Value, counter);
const removed: boolean = await live.counter.Value.remove(world, entity);
const mixed = await world.query({ project: [live.counter.Value, worldSchema.label.Value, live.counter.TYPE_ID] });
const first: live.counter.Value | null = mixed.rows[0]!.components[0];
const second: worldSchema.label.Value | null = mixed.rows[0]!.components[1];
const third: Record<string, unknown> | null = mixed.rows[0]!.components[2];
const single = await live.counter.Value.query(world, { filter: { entities: [entity] } });
const singleValue: live.counter.Value | null = single.rows[0]!.components[0];
const methods = new worldSchema.methods.Value({ set3: 1n, set2: 2n, get: 3n, remove: 4n, query: 5n });
await methods.set(world, entity);
// @ts-expect-error nominal component brands prevent same-shape typed writes
await world.setComponent(entity, live.counter.Value, new worldSchema.counter_copy.Value({ value: 7n }));
// @ts-expect-error named records are not component adapters
await world.getComponent(entity, schema.point.Point);
// @ts-expect-error tuple projection inference preserves column positions
const wrongColumn: worldSchema.label.Value | null = mixed.rows[0]!.components[0];
// @ts-expect-error the tuple has exactly three cells
mixed.rows[0]!.components[3];
// @ts-expect-error component-specific queries choose their own projection
await live.counter.Value.query(world, { project: [worldSchema.label.Value] });
// @ts-expect-error named value classes have no online component methods
await schema.point.Point.get(world, entity);
void [typed, removed, first, second, third, singleValue, wrongColumn];
const subscription = await world.subscribeQuery({ project: [live.counter.Value, worldSchema.label.Value, live.counter.TYPE_ID] });
const initialCounter: live.counter.Value | null | undefined = subscription.current?.rows[0]?.components[0];
const update = await subscription.next();
if (!update.done) {
  const label: worldSchema.label.Value | null = update.value.updated[0]!.components[1];
  // @ts-expect-error projected tuple positions remain typed in subscription changes
  const wrong: worldSchema.label.Value | null = update.value.added[0]!.components[0];
  void [label, wrong];
}
await subscription.close();
const instanceFeed = await world.subscribeInstances();
const scope = instanceFeed.current?.scope;
const lifecycle = world.observeLifecycle();
await lifecycle.close(); await instanceFeed.close();
void [initialCounter, scope];
const eventSource = eventSchema.diamond.Events.Changed.source(world, eventSchema.node_emitter.TYPE_ID);
const eventFeed = await eventSource.subscribe();
const event = await eventFeed.next();
if (!event.done) {
  const reading: eventSchema.reading.Reading = event.value.payload;
  // @ts-expect-error generated event payloads preserve nominal types and integer widths
  const wrong: number = event.value.payload.value;
  void [reading, wrong];
}
// @ts-expect-error publication is only available from the Node entry point
await eventSource.publish(1n);
await eventFeed.close();
const calls = new CallValueCodec(world.schemas, world.scope, {}, 16);
const callValue = calls.decode({ kind: "stream", value: { kind: "primitive", value: "u64" } }, Uint8Array.of(1));
const handle: bigint | undefined = callValue.streams[0]?.id;
// @ts-expect-error a transient codec cannot be passed to ordinary generated component serialization
counter.encode(calls);
// @ts-expect-error the call codec does not provide component serialization
calls.encodeComponent(live.counter.TYPE_ID, counter);
// @ts-expect-error introduced handles form a readonly declaration list
callValue.streams.push({ id: 1n, element: { kind: "primitive", value: "u64" } });
void handle;
const streamingCall = world.callable("test:typescript-streams@1.0.0/worker").start("input", [1n]);
const streamScope = await streamingCall.streams(), streamSender = await streamScope.sender(1n);
await streamSender.send(7n); await streamSender.close();
const streamResult: unknown = await streamingCall.result;
const terminal: string = await streamScope.ended();
// @ts-expect-error endpoint IDs use bigint
await streamScope.receiver(1);
// @ts-expect-error the dynamic stream result requires narrowing
const assumed: bigint = await streamingCall.result;
void [streamResult, terminal, assumed];

const generatedCall = new live.worker.Client(world).input(new Stream<bigint>(1n));
const generatedScope = await generatedCall.streams();
const generatedSender = await generatedScope.sender(new Stream<bigint>(1n));
await generatedSender.send(7n);
// @ts-expect-error typed senders reject the wrong integer representation
await generatedSender.send(7);
// @ts-expect-error handles retain invariant element types
const wrongHandle: Stream<string> = new Stream<bigint>(1n);
const generatedResult: bigint = await generatedCall.result;
// @ts-expect-error generated stream calls expose a separate method result
const wrongResult: bigint = await generatedCall;
void [wrongHandle, generatedResult, wrongResult];

import { test_typescript_conformance_v1_0_0 as shared } from "./generated.js";
const combinedAsset = new shared.asset.Asset({ entity: world.entity(1n), content: new Blob(world.scope, new Uint8Array(32)), payload: new Uint8Array(), edition: 1n });
const combinedCall = new shared.worker.Client(world).process(combinedAsset);
const combinedOutput: shared.output.Output = await combinedCall.result;
const combinedScope = await combinedCall.streams();
const combinedReceiver = await combinedScope.receiver(combinedOutput.updates);
const combinedItem = await combinedReceiver.next();
if (!combinedItem.done) { const edition: bigint = combinedItem.value; void edition; }
// @ts-expect-error a stream-bearing nominal result is not an ordinary method promise
const wrongCombined: shared.output.Output = await combinedCall;
void wrongCombined;
