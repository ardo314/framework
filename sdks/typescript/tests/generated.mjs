import { fixtureValue } from "./shared.mjs";

export function runGenerated(sdk, generated, clone, stale, fixtures) {
  const { Named, Some, Result, Entity, Scope, ValueCodec, ValueBinding, FrameworkError } = sdk;
  let checks = 0;
  const check = (condition, name) => { if (!condition) throw Error(name); checks++; };
  function fails(action, name) {
    try { action(); } catch (error) { check(error instanceof FrameworkError, `${name}: typed error`); return; }
    throw Error(`${name}: accepted invalid value`);
  }
  const hex = data => Array.from(data, b => b.toString(16).padStart(2, "0")).join("");
  const scope = new Scope(1n), codec = new ValueCodec(generated.SCHEMAS, scope);
  const schemas = generated.SCHEMAS, types = generated.t_e_v1_0_0;
  const Vectors = generated.t_e_v1_0_0.vectors.Value;
  const fields = schemas.component(Vectors.TYPE_ID), baseline = {};
  for (const vector of fixtures.vectors) if (!(vector.field in baseline)) baseline[vector.field] = fixtureValue(sdk, scope, vector.value);
  for (const vector of fixtures.vectors) {
    const dynamic = { ...baseline, [vector.field]: fixtureValue(sdk, scope, vector.value) };
    const value = Vectors.fromDynamic(dynamic, codec);
    check(value instanceof Vectors, `${vector.name}: component class`);
    const type = fields.find(f => f.name === vector.field).value;
    check(hex(codec.encode(type, value.toDynamic()[vector.field])) === vector.hex, `${vector.name}: generated to dynamic`);
    const decoded = Vectors.decode(codec, value.encode(codec));
    check(hex(codec.encode(type, decoded.toDynamic()[vector.field])) === vector.hex, `${vector.name}: generated round trip`);
    check(decoded.count instanceof types.count.Count && typeof decoded.count.value === "bigint", `${vector.name}: nested nominal class`);
  }
  const names = generated.test_typescript_v1_0_0;
  const point = new names.point.Point({ x: 1.0, y: 2.0 });
  const wrapped = new names.wrapped.Wrapped({ point: new Some(point), outcome: new Result(true, point),
    alias: new names.nested_alias.NestedAlias({ value: point }), points: [point] });
  const read = names.wrapped.Wrapped.decode(codec, wrapped.encode(codec));
  check(read.point instanceof Some && read.point.value instanceof names.point.Point, "nominal in option");
  check(read.outcome instanceof Result && read.outcome.value instanceof names.point.Point, "nominal in result");
  check(read.alias instanceof names.nested_alias.NestedAlias && read.alias.value instanceof names.point.Point, "nested nominal alias");
  check(read.points[0] instanceof names.point.Point, "nominal in list");
  check(Object.isFrozen(point), "outer generated values frozen");
  const linked = new names.linked.Linked({ reading: new generated.demo_types_v1_0_0.reading.Reading({ value: 42 }) });
  check(names.linked.Linked.decode(codec, linked.encode(codec)).reading instanceof generated.demo_types_v1_0_0.reading.Reading, "linked package class");
  const collision = new names.collisions.Collisions({ encode3: 1n, encode2: 2n, toDynamic3: 3n, toDynamic2: 4n,
    constructor3: 5n, constructor2: 6n, default: "ok" });
  const collisionRead = names.collisions.Collisions.decode(codec, collision.encode(codec));
  check(collisionRead.toDynamic().value["encode"] === 1n && collisionRead.toDynamic().value["constructor"] === 5n, "field collision mapping");
  const tuple = new names.annotations.Annotations({ empty: [], single: [7], packed: Uint8Array.of(0, 255) });
  check(hex(names.annotations.Annotations.decode(codec, tuple.encode(codec)).packed) === "00ff", "tuples and packed bytes");
  check(hex(new names.uint8_array.Uint8Array({ value: 1 }).encode(codec)) === "01", "builtin type name shadowing");
  check(hex(new names.object.Object({ value: 1 }).encode(codec)) === "01", "builtin runtime name shadowing");
  check(hex(new names.constructor_parameters.ConstructorParameters({ value: 1 }).encode(codec)) === "01", "utility type name shadowing");
  check(hex(new names.value.Value2({ value: 7n }).encode(codec)) === "07" && hex(new names.value2.Value2({ value: 7n }).encode(codec)) === "07", "reserved value name collision");
  const first = generated.foo_bar_baz_v1_0_0.count.Count, second = generated.foo_bar_baz_v1_0_0_2.count.Count;
  check(typeof first.decode(codec, new first({ value: 1n }).encode(codec)).value === "bigint", "package namespace collision first");
  check(typeof second.decode(codec, new second({ value: 1 }).encode(codec)).value === "number", "package namespace collision second");
  const versioned = generated.test_typescript_v2_0_0.counter.Value;
  check(versioned.decode(codec, new versioned({ value: 7n }).encode(codec)).value === 7n, "coexisting version class");
  const Empty = generated.test_typescript_v1_0_0.empty.Value;
  check(hex(new Empty({}).encode(codec)) === "80", "empty component");
  check(Empty.decode(codec, Uint8Array.of(0x80)) instanceof Empty, "empty component decode");

  fails(() => new names.point.Point({ x: 1 }), "missing constructor field");
  fails(() => new names.point.Point({ x: 1, y: 2, extra: true }), "extra constructor field");
  fails(() => new Empty(7), "non-object empty fields");
  fails(() => names.point.Point.fromDynamic(new Named(names.point.Point.TYPE_ID, { x: "wrong", y: 1 }), codec), "fromDynamic scalar validation");
  fails(() => names.point.Point.fromDynamic(new Named(names.point_copy.PointCopy.TYPE_ID, { x: 1, y: 2 }), codec), "fromDynamic exact nominal identity");
  fails(() => names.point.Point.fromDynamic(new Named(names.point.Point.TYPE_ID, point), codec), "mixed dynamic/generated model");
  fails(() => new names.value.Value2({ value: 7 }).encode(codec), "generated bigint range mapping");
  fails(() => new types.mode.Mode({ value: "missing" }).encode(codec), "generated enum case validation");
  fails(() => new types.payload.Payload({ value: { case: "number", value: "wrong" } }).encode(codec), "generated variant payload validation");
  const fixture = generated.test_bindings_v1_0_0;
  const rustPoint = new fixture.point.Point({ x: 3, y: 4 });
  const variant = new fixture.payload.Payload({ value: { case: "sample", value: rustPoint } });
  check(fixture.payload.Payload.decode(codec, variant.encode(codec)).value.value instanceof fixture.point.Point, "nominal variant payload");
  fails(() => new fixture.readings.Readings({ value: 1n }).encode(codec), "ordinary stream alias");
  fails(() => new fixture.batch.Batch({ values: [] }).encode(codec), "concealed stream schema even with no handles");
  fails(() => new fixture.handle.Handle({ target: new Entity(new Scope(1n), 1n) }).encode(codec), "generated foreign entity context");
  fails(() => new names.wrapped.Wrapped({ point: new Some(new clone.test_typescript_v1_0_0.point.Point({ x: 1, y: 2 })),
    outcome: new Result(false, "error"), alias: new names.nested_alias.NestedAlias({ value: point }), points: [] }).toDynamic(), "foreign generated module class");
  check(names.point.Point.decode(codec, new clone.test_typescript_v1_0_0.point.Point({ x: 1, y: 2 }).encode(codec)) instanceof names.point.Point, "wire interoperability across generated copies");
  fails(() => new types.count.Count({ value: 1n }).encode(new ValueCodec(stale.SCHEMAS, scope)), "stale codec fingerprint");
  fails(() => new stale.t_e_v1_0_0.count.Count({ value: 1n }).encode(codec), "stale generated package fingerprint");
  const values = [], cyclic = new fixture.names.Names({ value: values }); values.push(cyclic);
  fails(() => cyclic.toDynamic(), "cyclic application value bound");
  const malformed = new names.value.Value2({ value: new Named(types.count.Count.TYPE_ID, 1n) });
  fails(() => malformed.toDynamic(), "mixed generated/dynamic nominal input");
  class Unregistered extends ValueBinding {}
  fails(() => new Unregistered().toDynamic(), "unregistered value subclass");
  return { checks };
}
