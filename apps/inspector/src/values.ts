/** Lossless editor notation. Schema meaning and validation remain in the public SDK. */
import { Behaviour, Blob, CallValueCodec, Entity, Named, Result, Service, Some, ValueError, Variant } from "@framework/world-sdk";
import type { CallValue, Definition, Field, StreamValue, ValueType, World } from "@framework/world-sdk";
export const TEXT_LIMIT = 2 * 1024 * 1024;
function require(condition: unknown, message = "Value does not match the editor notation."): asserts condition { if (!condition) throw new ValueError(message); }
function object(value: unknown, names: readonly string[]): Record<string, unknown> {
  require(value !== null && typeof value === "object" && Object.getPrototypeOf(value) === Object.prototype);
  require(Object.keys(value).sort().join("\0") === [...names].sort().join("\0"), "Object fields must match the schema exactly."); return value as Record<string, unknown>;
}
function integer(value: unknown): bigint { require(typeof value === "string" && /^-?(0|[1-9][0-9]*)$/.test(value), "64-bit integers and reference IDs use quoted decimal strings."); return BigInt(value); }
function bytes(value: unknown): Uint8Array {
  require(typeof value === "string" && value.length <= TEXT_LIMIT && /^(?:[0-9a-f]{2})*$/.test(value), "Byte values use lowercase hexadecimal strings.");
  return Uint8Array.from(value.match(/../g) ?? [], v => parseInt(v, 16));
}
function hex(value: Uint8Array): string { require(value.length <= TEXT_LIMIT / 2, "Bytes exceed the editor text limit."); return Array.from(value, b => b.toString(16).padStart(2, "0")).join(""); }
function convert(world: World, reading: boolean, shape: ValueType | readonly Field[], input: unknown, streams?: StreamValue[]): unknown {
  let work = 32768, textBudget = TEXT_LIMIT;
  const text = (size: number): void => { textBudget -= size; require(textBudget >= 0, "Value exceeds the editor text limit."); };
  const fields = (shape: readonly Field[], value: unknown, depth: number): unknown => {
    for (const field of shape) text(field.name.length);
    const source = object(value, shape.map(f => f.name)); return Object.fromEntries(shape.map(f => [f.name, walk(f.value, source[f.name], depth + 1)]));
  };
  const definition = (shape: Definition, value: unknown, depth: number): unknown => {
    if (shape.kind === "record") return fields(shape.fields, value, depth + 1);
    if (shape.kind === "alias") return walk(shape.value, value, depth + 1);
    if (shape.kind === "enum") { work -= shape.cases.length; require(work >= 0, "Editor item limit exceeded."); require(typeof value === "string" && shape.cases.includes(value)); text(value.length + 8); return value; }
    if (shape.kind === "flags") {
      work -= shape.cases.length; require(work >= 0, "Editor item limit exceeded.");
      if (reading) { require(value instanceof Set); const selected = shape.cases.filter(c => value.has(c)); require(selected.length === value.size); for (const name of selected) text(name.length + 8); return selected; }
      const cases = new Set(shape.cases); require(Array.isArray(value) && value.length <= shape.cases.length && value.every(v => typeof v === "string" && cases.has(v)) && new Set(value).size === value.length); for (const name of value) text(name.length + 8); return new Set(value);
    }
    require(shape.kind === "variant");
    work -= shape.cases.length; require(work >= 0, "Editor item limit exceeded.");
    const variant = reading ? (require(value instanceof Variant), { case: value.case, value: value.value }) : object(value, ["case", "value"]);
    const selected = shape.cases.find(c => c.name === variant.case); require(selected, "Unknown variant case.");
    text(selected.name.length + 16);
    const payload = selected.payload ? walk(selected.payload, variant.value, depth + 1) : (require(variant.value === null), null);
    return reading ? { case: variant.case, value: payload } : new Variant(selected.name, payload);
  };
  const walk = (type: ValueType, value: unknown, depth: number): unknown => {
    require(--work >= 0 && depth <= 32, "Editor value depth/item limit exceeded.");
    text(typeof value === "string" ? value.length + 8 : 8);
    switch (type.kind) {
      case "primitive": {
        switch (type.value) {
          case "u64": case "s64": if (reading) { require(typeof value === "bigint"); const integer = value.toString(); text(integer.length); return integer; } return integer(value);
          case "entity-ref": if (reading) { require(value instanceof Entity && value.scope === world.scope); return value.id.toString(); } return world.entity(integer(value));
          case "blob": if (reading) { require(value instanceof Blob && value.scope === world.scope); const key = value.key; text(key.length * 2); return hex(key); } return new Blob(world.scope, bytes(value));
          case "f32": case "f64": if (reading) { require(typeof value === "number"); return Object.is(value, -0) ? "-0" : Number.isFinite(value) ? value : String(value); }
            if (value === "-0") return -0; if (value === "NaN") return NaN; if (value === "Infinity") return Infinity; if (value === "-Infinity") return -Infinity; require(typeof value === "number"); return value;
          default: return value;
        }
      }
      case "named": {
        if (reading) { require(value instanceof Named && value.typeId === type.value); return definition(world.schemas.definition(type.value), value.value, depth + 1); }
        return new Named(type.value, definition(world.schemas.definition(type.value), value, depth + 1));
      }
      case "behaviour-ref": {
        if (reading) { require(value instanceof Behaviour && value.entity.scope === world.scope); text(value.typeId.length + 32); return { entity: value.entity.id.toString(), typeId: value.typeId }; }
        const source = object(value, ["entity", "typeId"]); require(typeof source.typeId === "string"); return new Behaviour(world.entity(integer(source.entity)), source.typeId);
      }
      case "service-ref": {
        if (reading) { require(value instanceof Service && value.scope === world.scope); text(value.typeId.length + 16); return { typeId: value.typeId }; }
        const source = object(value, ["typeId"]); require(typeof source.typeId === "string"); return new Service(world.scope, source.typeId);
      }
      case "list": if (type.value.kind === "primitive" && type.value.value === "u8") { if (reading) { require(value instanceof Uint8Array); text(value.length * 2); return hex(value); } return bytes(value); }
        require(Array.isArray(value) && value.length <= 4096); return value.map(v => walk(type.value, v, depth + 1));
      case "tuple": require(Array.isArray(value) && value.length === type.value.length); return value.map((v, i) => walk(type.value[i]!, v, depth + 1));
      case "option": if (value === null) return null;
        if (reading) { require(value instanceof Some); return { some: walk(type.value, value.value, depth + 1) }; }
        return new Some(walk(type.value, object(value, ["some"]).some, depth + 1));
      case "result": {
        let ok: boolean, payload: unknown;
        if (reading) { require(value instanceof Result); ok = value.ok; payload = value.value; }
        else { require(value !== null && typeof value === "object"); ok = Object.hasOwn(value, "ok"); payload = object(value, [ok ? "ok" : "error"])[ok ? "ok" : "error"]; }
        const arm = ok ? type.value.ok : type.value.error; const mapped = arm ? walk(arm, payload, depth + 1) : (require(payload === null), null);
        return reading ? { [ok ? "ok" : "error"]: mapped } : new Result(ok, mapped);
      }
      case "stream": {
        require(streams, "Stream values require the streaming invocation UI.");
        const id = reading ? value : integer(object(value, ["stream"]).stream);
        require(typeof id === "bigint" && id > 0n && id < 1n << 64n, "Stream handles must be positive 64-bit decimal IDs.");
        require(streams.length < 16, "Stream declaration display limit exceeded."); streams.push({ id, element: type.value });
        return reading ? { stream: id.toString() } : id;
      }
    }
  };
  return "kind" in shape ? walk(shape, input, 0) : fields(shape, input, 0);
}
export function formatComponent(world: World, typeId: string, value: unknown): string {
  const text = JSON.stringify(convert(world, true, world.schemas.component(typeId), value), null, 2); require(text.length <= TEXT_LIMIT, "Component exceeds the editor text limit."); return text;
}
export function parseComponent(world: World, typeId: string, text: string): unknown {
  require(text.length <= TEXT_LIMIT, "Component exceeds the editor text limit.");
  let value: unknown; try { value = JSON.parse(text); } catch { throw new ValueError("Enter valid JSON using the component's schema fields."); }
  const result = convert(world, false, world.schemas.component(typeId), value); world.codec.encodeComponent(typeId, result); return result;
}
export function parseValue(world: World, type: ValueType, text: string): unknown {
  require(text.length <= TEXT_LIMIT, "Value exceeds the editor text limit.");
  let value: unknown; try { value = JSON.parse(text); } catch { throw new ValueError("Enter valid JSON using the reflected value notation."); }
  const result = convert(world, false, type, value); world.codec.encode(type, result); return result;
}
export function formatValue(world: World, type: ValueType, value: unknown): string {
  const text = JSON.stringify(convert(world, true, type, value), null, 2); require(text.length <= TEXT_LIMIT, "Value exceeds the editor text limit."); return text;
}
export function parseCallValue(world: World, type: ValueType, text: string): CallValue {
  require(text.length <= TEXT_LIMIT, "Value exceeds the editor text limit.");
  let value: unknown; try { value = JSON.parse(text); } catch { throw new ValueError("Enter valid JSON using the reflected value notation."); }
  const mapped = convert(world, false, type, value, []), codec = new CallValueCodec(world.schemas, world.scope, { ...world.codec.limits, maxBytes: TEXT_LIMIT * 2 });
  return codec.decode(type, codec.encode(type, mapped));
}
export function formatCallValue(world: World, type: ValueType, value: unknown): { text: string; streams: readonly StreamValue[] } {
  const streams: StreamValue[] = [], text = JSON.stringify(convert(world, true, type, value, streams), null, 2);
  require(text.length <= TEXT_LIMIT, "Value exceeds the editor text limit."); return { text, streams };
}
