import { Some, Result, Scope, ValueCodec } from "@framework/world-sdk";
import { SCHEMAS, test_bindings_v1_0_0 as schema, test_typescript_v1_0_0 as names } from "./generated.js";

const point = new schema.values.Point({ x: 1.0, y: 2.0 });
const payload = new schema.values.Payload({ value: { case: "sample", value: point } });
if (payload.value.case === "sample") { const x: number = payload.value.value.x; void x; }
const count = new names.class_.Value3({ value: 7n });
const tuple = new names.class_.Annotations({ empty: [], single: [7], packed: new Uint8Array([0, 255]) });
const codec = new ValueCodec(SCHEMAS, new Scope(1n));
const encoded: Uint8Array = point.encode(codec);
const decoded: schema.values.Point = schema.values.Point.decode(codec, encoded);
const flags = new schema.values.Features({ value: new Set(["read", "write"]) });
const mode = new schema.values.Mode({ value: "on" });
void [count, tuple, decoded, flags, mode, new Some(point), new Result(true, point)];

// @ts-expect-error distinct schema classes remain nominal even with identical fields
const foreign: names.class_.Point = new names.class_.PointCopy({ x: 1, y: 2 });
// @ts-expect-error u64 values are bigint
new names.class_.Value3({ value: 7 });
// @ts-expect-error variant tags and payloads are correlated
new schema.values.Payload({ value: { case: "sample", value: "wrong" } });
// @ts-expect-error invalid enum case
new schema.values.Mode({ value: "missing" });
// @ts-expect-error flag sets retain literal schema cases
new schema.values.Features({ value: new Set(["missing"]) });
// @ts-expect-error field readonly applies to generated values
point.x = 2;
// @ts-expect-error stream handles are unavailable through the ordinary generated value API
new schema.values.Readings({ value: 1n });
// @ts-expect-error empty components require an object
new names.empty.Value(1);
void foreign;
