import { fixtureValue } from "./shared.mjs";
export async function runCallValues(sdk, cbor, bundle, fixtures) {
  let checks = 0;
  const check = (v, message = "call value assertion failed") => { checks++; if (!v) throw new Error(message); };
  const fails = action => { try { action(); } catch (error) { check(error instanceof sdk.FrameworkError, `expected typed error, got ${error}`); return; } throw new Error("accepted invalid call value"); };
  const hex = data => [...data].map(b => b.toString(16).padStart(2, "0")).join("");
  const primitive = value => ({ kind: "primitive", value }), stream = value => ({ kind: "stream", value });
  const schemas = await sdk.Schemas.fromBundle(bundle), scope = new sdk.Scope(1n), codec = new sdk.CallValueCodec(schemas, scope), ordinary = new sdk.ValueCodec(schemas, scope);
  const prefix = "test:typescript-call@1.0.0/values/", u64 = primitive("u64"), string = primitive("string"), handle = stream(u64);
  const named = value => ({ kind: "named", value: prefix + value });
  const cases = [], results = [];
  const describe = streams => streams.map(({ id, element }) => ({ id: id.toString(), element }));
  const roundtrip = (type, value, ids, expectedHex) => {
    const encoded = codec.encode(type, value), result = codec.decode(type, encoded);
    check(hex(codec.encode(type, result.value)) === hex(encoded));
    check(result.streams.map(s => s.id).join() === ids.map(String).join());
    check(Object.isFrozen(result) && Object.isFrozen(result.streams) && result.streams.every(Object.isFrozen));
    if (expectedHex) check(hex(encoded) === expectedHex);
    cases.push({ type, hex: hex(encoded) }); results.push({ hex: hex(encoded), streams: describe(result.streams) }); return result;
  };
  roundtrip(handle, 1n, [1n], "01");
  roundtrip(handle, (1n << 64n) - 1n, [(1n << 64n) - 1n], "1bffffffffffffffff");
  roundtrip(u64, 1n, [], "01");
  roundtrip({ kind: "tuple", value: [handle, u64] }, [7n, 7n], [7n], "820707");
  roundtrip({ kind: "list", value: handle }, [1n, 2n, 3n], [1n, 2n, 3n]);
  roundtrip({ kind: "list", value: handle }, [], []);
  roundtrip({ kind: "option", value: handle }, null, []);
  roundtrip({ kind: "option", value: handle }, new sdk.Some(9n), [9n]);
  roundtrip({ kind: "result", value: { ok: handle, error: stream(string) } }, new sdk.Result(false, 10n), [10n]);
  roundtrip(named("chunks"), new sdk.Named(prefix + "chunks", 7n), [7n]);
  const envelope = roundtrip(named("envelope"), new sdk.Named(prefix + "envelope", {
    data: new sdk.Some(new sdk.Named(prefix + "chunks", 7n)), other: 8n, owner: new sdk.Entity(scope, 1n),
  }), [7n, 8n], "8381070801");
  check(envelope.value.value.owner.scope === scope && envelope.streams[0].element.kind === "list" && envelope.streams[1].element.kind === "stream");
  roundtrip(named("choice"), new sdk.Named(prefix + "choice", new sdk.Variant("input", new sdk.Named(prefix + "chunks", 11n))), [11n]);
  roundtrip(named("choice"), new sdk.Named(prefix + "choice", new sdk.Variant("domain", new sdk.Result(true, 12n))), [12n]);
  roundtrip(named("choice"), new sdk.Named(prefix + "choice", new sdk.Variant("none")), []);
  roundtrip(named("collection"), new sdk.Named(prefix + "collection", [new sdk.Some(13n), null, new sdk.Some(14n)]), [13n, 14n]);
  const nested = roundtrip(stream(stream(u64)), 15n, [15n]);
  check(nested.streams[0].element.kind === "stream", "nested channels are declared only when their containing item arrives");
  roundtrip(nested.streams[0].element, 16n, [16n]);
  // Value codecs enumerate occurrences. Invocation-wide uniqueness/ownership is a routing responsibility.
  roundtrip({ kind: "tuple", value: [handle, stream(string)] }, [7n, 7n], [7n, 7n]);
  roundtrip(stream({ kind: "named", value: "test:sdk@1.0.0/values/count" }), 17n, [17n]);
  roundtrip(stream({ kind: "behaviour-ref", value: "test:sdk@1.0.0/sensor" }), 18n, [18n]);
  roundtrip(stream({ kind: "service-ref", value: "test:sdk@1.0.0/worker" }), 19n, [19n]);
  roundtrip({ kind: "result", value: { ok: handle, error: null } }, new sdk.Result(false), []);
  const packedType = { kind: "tuple", value: [{ kind: "list", value: primitive("u8") }, handle] };
  const packed = codec.encode(packedType, [Uint8Array.of(1, 2, 255), 20n]);
  const unpacked = codec.decode(packedType, packed); packed.fill(0);
  check(unpacked.value[0].join() === "1,2,255" && unpacked.streams[0].id === 20n);
  const one = new sdk.CallValueCodec(schemas, scope, {}, 1), zero = new sdk.CallValueCodec(schemas, scope, {}, 0);
  fails(() => zero.encode(handle, 1n)); fails(() => zero.decode(handle, Uint8Array.of(1)));
  fails(() => one.encode({ kind: "list", value: handle }, [1n, 2n]));
  fails(() => one.decode({ kind: "list", value: handle }, cbor.encode([1n, 2n])));
  check(zero.decode(u64, Uint8Array.of(1)).streams.length === 0);
  for (const limit of [-1, 0.5, NaN, Infinity, 32769]) fails(() => new sdk.CallValueCodec(schemas, scope, {}, limit));
  for (const value of [0n, -1n, 1n << 64n, 1, true, "1", new sdk.Some(1n)]) fails(() => codec.encode(handle, value));
  for (const data of ["00", "20", "f5", "1801", "0100", "f6", "8101", "fb3ff0000000000000"]) {
    fails(() => codec.decode(handle, Uint8Array.from(data.match(/../g), b => parseInt(b, 16))));
    cases.push({ type: handle, hex: data }); results.push({ rejected: true });
  }
  cases.push({ type: { kind: "list", value: handle }, hex: "820102", maxStreams: 1 }); results.push({ rejected: true });
  fails(() => ordinary.encode(handle, 1n)); fails(() => ordinary.decode(handle, Uint8Array.of(1)));
  fails(() => ordinary.encode(named("chunks"), new sdk.Named(prefix + "chunks", 1n)));
  fails(() => ordinary.decode(named("chunks"), Uint8Array.of(1)));
  fails(() => codec.encode(primitive("entity-ref"), new sdk.Entity(new sdk.Scope(1n), 1n)));
  const element = { kind: "tuple", value: [u64, primitive("entity-ref")] }, type = stream(element);
  const detached = codec.decode(type, Uint8Array.of(1)); element.value.length = 0;
  check(detached.streams[0].element.value.length === 2);
  detached.streams[0].element.value.length = 0;
  check(codec.decode(stream({ kind: "tuple", value: [u64] }), Uint8Array.of(1)).streams[0].element.value.length === 1);
  const cycle = { kind: "list" }; cycle.value = cycle;
  for (const element of [cycle, null, { kind: "primitive", value: "unknown" }, { kind: "named", value: "unknown" },
    { kind: "tuple", value: new Array(1) }, { kind: "result", value: {} }, { kind: "field", value: u64 },
    { kind: "behaviour-ref", value: "test:sdk@1.0.0/counter" }]) fails(() => codec.decode(stream(element), Uint8Array.of(1)));
  fails(() => new sdk.CallValueCodec(schemas, scope, { maxItems: 2 }).decode(stream({ kind: "tuple", value: [u64, u64] }), Uint8Array.of(1)));
  fails(() => new sdk.CallValueCodec(schemas, scope, { maxItems: 3 }).decode({ kind: "tuple", value: [
    stream({ kind: "tuple", value: [u64] }), stream({ kind: "tuple", value: [u64] }),
  ] }, cbor.encode([1n, 2n])));
  fails(() => new sdk.CallValueCodec(schemas, scope, { maxArray: 1 }).decode(stream({ kind: "tuple", value: [u64, u64] }), Uint8Array.of(1)));
  fails(() => new sdk.CallValueCodec(schemas, scope, { maxDepth: 0 }).decode(stream(stream(u64)), Uint8Array.of(1)));
  fails(() => new sdk.CallValueCodec(schemas, scope, { maxBytes: 1 }).encode(handle, 24n));
  // The transient profile preserves every ordinary golden-vector mapping.
  const goldenType = name => schemas.component("t:e@1.0.0/vectors").find(f => f.name === name).value;
  for (const fixture of fixtures.vectors) {
    const value = fixtureValue(sdk, scope, fixture.value), data = codec.encode(goldenType(fixture.field), value);
    check(hex(data) === fixture.hex, fixture.name); check(codec.decode(goldenType(fixture.field), data).streams.length === 0);
  }
  return { checks, cases, results };
}
