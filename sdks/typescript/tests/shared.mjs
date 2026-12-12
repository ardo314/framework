// Exactly the same installed-package acceptance suite runs in Node and a real browser.
export function fixtureValue(sdk, scope, node) {
  const { Entity, Blob, Behaviour, Service, Named, Some, Result, Variant } = sdk;
  const logical = value => fixtureValue(sdk, scope, value);
  const bytes = hex => Uint8Array.from(hex.match(/../g) ?? [], b => parseInt(b, 16));
  const [tag, value] = Object.entries(node)[0];
  if (/^[us](8|16|32|64)$/.test(tag)) return tag.endsWith("64") ? BigInt(value) : Number(value);
  if (tag === "f32" || tag === "f64") { const data = bytes(value), view = new DataView(data.buffer); return tag === "f32" ? view.getFloat32(0) : view.getFloat64(0); }
  if (["bool", "string", "char", "enum"].includes(tag)) return value;
  if (tag === "bytes") return bytes(value);
  if (tag === "blob") return new Blob(scope, bytes(value));
  if (tag === "entity") return new Entity(scope, BigInt(value));
  if (tag === "behaviour") return new Behaviour(new Entity(scope, BigInt(value.entity)), value.type);
  if (tag === "service") return new Service(scope, value);
  if (tag === "named") return new Named(value.id, logical(value.value));
  if (tag === "option") return value === null ? null : new Some(logical(value));
  if (tag === "result") return new Result(value.ok, value.payload === null ? null : logical(value.payload));
  if (tag === "variant") return new Variant(value.case, value.payload === null ? null : logical(value.payload));
  if (tag === "flags") return new Set(value);
  if (tag === "record") return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, logical(v)]));
  if (tag === "tuple" || tag === "list") return value.map(logical);
  throw Error(`unknown fixture node: ${tag}`);
}
export async function run(sdk, bundle, fixtures) {
  const { Schemas, Scope, Entity, Blob, Behaviour, Service, Named, Some, Result, Variant, ValueCodec, FrameworkError } = sdk;
  let checks = 0;
  const check = (condition, name) => { if (!condition) throw Error(name); checks++; };
  function fails(action, name) {
    try { action(); } catch (e) { check(e instanceof FrameworkError, `${name}: typed error`); return; }
    throw Error(`${name}: accepted malformed input`);
  }
  async function rejects(action, name) {
    try { await action(); } catch (e) { check(e instanceof FrameworkError, `${name}: typed error`); return; }
    throw Error(`${name}: accepted malformed reflection`);
  }
  const bytes = hex => Uint8Array.from(hex.match(/../g) ?? [], b => parseInt(b, 16));
  const hex = data => Array.from(data, b => b.toString(16).padStart(2, "0")).join("");
  const primitive = value => ({ kind: "primitive", value });
  const schemas = await Schemas.fromBundle(bundle);
  const scope = new Scope(1n), codec = new ValueCodec(schemas, scope);
  const logical = node => fixtureValue(sdk, scope, node);
  function normalized(value) {
    if (typeof value === "bigint") return ["bigint", value.toString()];
    if (typeof value === "number") return ["number", Number.isNaN(value) ? "nan" : Object.is(value, -0) ? "-0" : String(value)];
    if (value instanceof Uint8Array) return ["bytes", hex(value)];
    if (value instanceof Blob) return ["blob", hex(value.key), value.scope.world.toString()];
    if (value instanceof Scope) return ["scope", value.world.toString()];
    if (value instanceof Set) return ["set", [...value].sort()];
    if (Array.isArray(value)) return value.map(normalized);
    if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).sort().map(([k, v]) => [k, normalized(v)]));
    return value;
  }
  const equal = (a, b) => JSON.stringify(normalized(a)) === JSON.stringify(normalized(b));
  const fields = schemas.component("t:e@1.0.0/vectors");
  for (const vector of fixtures.vectors) {
    const ty = fields.find(f => f.name === vector.field).value;
    const value = logical(vector.value);
    check(hex(codec.encode(ty, value)) === vector.hex, `${vector.name}: encoding`);
    const decoded = codec.decode(ty, bytes(vector.hex));
    const expected = vector.field === "bytes" && Array.isArray(value) ? Uint8Array.from(value) : value;
    check(equal(decoded, expected), `${vector.name}: decoding`);
    check(hex(codec.encode(ty, decoded)) === vector.hex, `${vector.name}: re-encoding`);
  }
  check(typeof codec.decode(primitive("u64"), bytes("01")) === "bigint", "small u64 stays bigint");
  check(typeof codec.decode(primitive("s64"), bytes("01")) === "bigint", "small s64 stays bigint");
  fails(() => codec.encode(primitive("u64"), 1), "u64 refuses number");
  fails(() => codec.encode(primitive("u32"), 1n), "u32 refuses bigint");
  for (const [type, value] of [["u8", 256], ["u16", -1], ["u32", 1.5], ["u64", 1n << 64n], ["s64", -(1n << 63n) - 1n], ["bool", 0], ["f32", "1"], ["char", "ab"], ["char", "\ud800"], ["string", "\udfff"]])
    fails(() => codec.encode(primitive(type), value), `invalid ${type}`);
  check(codec.decode(primitive("string"), codec.encode(primitive("string"), "\ufefftext")) === "\ufefftext", "UTF-8 BOM is content");
  for (const wire of ["", "ff", "f6", "9f", "a0", "c000", "1800", "190001", "1a00000001", "1b0000000000000001", "8200", "00ff", "61ff", "63eda080", "fa7fa00000", "fb7ff0000000000001"])
    fails(() => codec.decode(primitive("u64"), bytes(wire)), `malformed CBOR ${wire}`);
  fails(() => codec.decode(primitive("f32"), bytes("fb3ff0000000000000")), "float width mismatch");
  fails(() => codec.encode(primitive("f32"), Number.MAX_VALUE), "f32 overflow");
  const mode = fields.find(f => f.name === "mode").value, flags = fields.find(f => f.name === "access").value;
  fails(() => codec.decode(mode, bytes("02")), "enum tag out of range");
  fails(() => codec.decode(flags, bytes("820000")), "duplicate flags");
  fails(() => codec.decode(flags, bytes("820200")), "unordered flags");
  fails(() => codec.encode(mode, "on"), "missing nominal wrapper");
  fails(() => codec.encode(mode, new Named("wrong", "on")), "wrong nominal identity");
  fails(() => codec.encode({ kind: "stream", value: primitive("u64") }, 1n), "ordinary stream encoding");
  fails(() => codec.decode({ kind: "stream", value: primitive("u64") }, bytes("01")), "ordinary stream decoding");
  fails(() => codec.decode(primitive("entity-ref"), bytes("00")), "zero entity");
  const foreign = new Scope(1n);
  for (const [field, value] of [["entity", new Entity(foreign, 1n)], ["blob", new Blob(foreign, bytes("00"))],
    ["behaviour", new Behaviour(new Entity(foreign, 1n), "t:e@1.0.0/device")], ["service", new Service(foreign, "t:e@1.0.0/worker")]])
    fails(() => codec.encode(fields.find(f => f.name === field).value, value), `foreign ${field}`);
  fails(() => codec.encode(fields.find(f => f.name === "service").value, new Service(scope, "t:e@1.0.0/other-worker")), "unrelated concrete service");
  const ordered = codec.encodeComponent("t:e@1.0.0/ordered", { a: "ok", z: 7 });
  check(hex(ordered) === "8207626f6b", "component schema order");
  check(equal(codec.decodeComponent("t:e@1.0.0/ordered", ordered), { z: 7, a: "ok" }), "component round trip");
  fails(() => codec.encodeComponent("t:e@1.0.0/ordered", { z: 7, a: "ok", extra: true }), "extra component field");
  const bytesType = fields.find(f => f.name === "bytes").value;
  fails(() => new ValueCodec(schemas, scope, { maxBytes: 2 }).encode(bytesType, bytes("00ff")), "encoded byte bound");
  fails(() => new ValueCodec(schemas, scope, { maxBytes: 2 }).decode(bytesType, bytes("4200ff")), "decoded byte bound");
  for (const options of [{ maxDepth: 65 }, { maxArray: 0 }, { maxItems: -1 }, { maxBytes: 2 ** 31 + 1 }])
    fails(() => new ValueCodec(schemas, scope, options), "invalid bounds");
  fails(() => new ValueCodec(schemas, scope, { maxItems: 1 }).encode({ kind: "tuple", value: [primitive("u8")] }, [1]), "item bound");
  fails(() => new ValueCodec(schemas, scope, { maxString: 1 }).encode(primitive("string"), "é"), "UTF-8 string byte bound");
  fails(() => new ValueCodec(schemas, scope, { maxArray: 1 }).decode(flags, bytes("820002")), "array bound");
  let ty = primitive("u8"), nested = 1;
  for (let i = 0; i < 34; i++) { ty = { kind: "list", value: ty }; nested = [nested]; }
  fails(() => codec.encode(ty, nested), "value depth bound");
  const key = bytes("00ff"), blob = new Blob(scope, key); key[0] = 9; blob.key[0] = 9;
  check(hex(blob.key) === "00ff", "blob key copies");
  const encoded = bytes("4200ff"), decoded = codec.decode(bytesType, encoded); encoded[1] = 9;
  check(hex(decoded) === "00ff", "decoded bytes detached");
  const packages = schemas.packages; packages[0].declarations.length = 0;
  check(schemas.component("t:e@1.0.0/ordered").length === 2, "reflection detached");

  // Rehash malformed metadata to distinguish structural/link validation from mere hash checks.
  function canonical(v) {
    if (Array.isArray(v)) return "[" + v.map(canonical).join(",") + "]";
    if (v && typeof v === "object") return "{" + Object.keys(v).sort().map(k => JSON.stringify(k) + ":" + canonical(v[k])).join(",") + "}";
    return JSON.stringify(v);
  }
  async function rehash(b) {
    for (const p of b.packages) {
      const data = new TextEncoder().encode("framework-schema-sha256-v0.1\0" + canonical(p.schema));
      p.fingerprint = "sha256:" + hex(new Uint8Array(await crypto.subtle.digest("SHA-256", data)));
    }
    return b;
  }
  for (const mutation of [
    b => { b.packages[0].fingerprint = "sha256:" + "0".repeat(64); },
    b => { b.packages.push(b.packages[0]); },
    b => { b.packages = b.packages.filter(p => p.schema.package !== "demo:types@1.0.0"); },
    b => { b.packages.find(p => p.schema.package === "demo:api@1.0.0").schema.dependencies[0].fingerprint = "sha256:" + "0".repeat(64); },
  ]) { const b = structuredClone(bundle); mutation(b); await rejects(() => Schemas.fromBundle(b), "bad bundle identity/dependency"); }
  const base = bundle.packages.find(p => p.schema.package === "t:e@1.0.0");
  const linked = { kind: "named", value: "demo:types@1.0.0/values/reading" };
  const linkedValue = new Named(linked.value, { value: 4294967295 });
  check(hex(codec.encode(linked, linkedValue)) === "811affffffff", "linked nominal schema");
  check(equal(codec.decode(linked, codec.encode(linked, linkedValue)), linkedValue), "linked nominal round trip");
  const versions = { format: bundle.format, packages: [structuredClone(base), JSON.parse(JSON.stringify(base).replaceAll("t:e@1.0.0", "t:e@1.0.1"))] };
  await rehash(versions); const coexisting = await Schemas.fromBundle(versions);
  check(coexisting.fingerprint("t:e@1.0.0") !== coexisting.fingerprint("t:e@1.0.1"), "exact versions coexist");
  fails(() => coexisting.fingerprint("t:e@1.0.2"), "no compatible version substitution");
  const dependency = structuredClone(bundle);
  dependency.packages.find(p => p.schema.package === "demo:api@1.0.0").schema.dependencies[0].fingerprint = "sha256:" + "0".repeat(64);
  await rehash(dependency); await rejects(() => Schemas.fromBundle(dependency), "rehashed dependency mismatch");
  for (const mutate of [
    s => { s.declarations[0].id = "wrong"; },
    s => { s.declarations.find(d => d.name === "ordered").members[0].value = { kind: "primitive", value: "unknown" }; },
    s => { s.declarations.find(d => d.name === "ordered").members[0].value = { kind: "named", value: "t:e@1.0.0/types/missing" }; },
    s => { s.declarations.find(d => d.name === "types").members.find(m => m.name === "count").value = { kind: "named", value: "t:e@1.0.0/types/count" }; },
    s => { s.declarations.find(d => d.name === "sensor").implements = ["t:e@1.0.0/sensor"]; },
    s => { s.declarations.find(d => d.name === "ordered").members[0].value = { kind: "behaviour-ref", value: "t:e@1.0.0/worker" }; },
    s => { s.declarations.find(d => d.name === "ordered").members.push(structuredClone(s.declarations.find(d => d.name === "ordered").members[0])); },
    s => { s.declarations.find(d => d.name === "types").members.find(m => m.name === "mode").cases = ["on", "on"]; },
    s => { s.declarations.find(d => d.name === "ordered").members[0].value = { kind: "stream", value: primitive("u64") }; },
  ]) {
    const b = { format: bundle.format, packages: [structuredClone(base)] }; mutate(b.packages[0].schema); await rehash(b);
    await rejects(() => Schemas.fromBundle(b), "malformed rehashed schema");
  }
  const rows = bundle.packages.map(p => [p.schema.package, p.fingerprint, new TextEncoder().encode(canonical(p.schema))]);
  const pending = Schemas.fromRows(rows); for (const row of rows) row[2].fill(0);
  const loaded = await pending; check(loaded.component("t:e@1.0.0/ordered").length === 2, "reflection snapshot before hash awaits");
  const text = canonical(base.schema), data = new TextEncoder().encode(text.replace('"format":', '"format":"duplicate","format":'));
  const hashData = new TextEncoder().encode("framework-schema-sha256-v0.1\0" + new TextDecoder().decode(data));
  const hash = "sha256:" + hex(new Uint8Array(await crypto.subtle.digest("SHA-256", hashData)));
  await rejects(() => Schemas.fromRows([[base.schema.package, hash, data]]), "duplicate canonical JSON key");
  await rejects(() => Schemas.fromBundle(bundle, { maxBytes: 16 }), "reflection byte budget");
  await rejects(() => Schemas.fromBundle(bundle, { maxItems: 2 }), "reflection work budget");
  for (const id of ["t-:e@1.0.0", "t:e@01.0.0", "t:e@1.0.0-01", "t:e@1.0.0-a..b", "t:e@18446744073709551616.0.0"]) {
    const data = new TextEncoder().encode(text);
    await rejects(() => Schemas.fromRows([[id, base.fingerprint, data]]), "invalid exact package identity");
  }
  return { vectors: fixtures.vectors.length, checks };
}
