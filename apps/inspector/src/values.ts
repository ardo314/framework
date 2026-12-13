/** Lossless editor notation. Schema meaning and validation remain in the public SDK. */
import { Behaviour, Blob, Entity, Named, Result, Service, Some, ValueError, Variant } from "@framework/world-sdk";
import type { Definition, Field, ValueType, World } from "@framework/world-sdk";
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
function hex(value: Uint8Array): string { return Array.from(value, b => b.toString(16).padStart(2, "0")).join(""); }
function convert(world: World, reading: boolean, typeId: string, input: unknown): unknown {
  let work = 32768;
  const fields = (shape: readonly Field[], value: unknown, depth: number): unknown => {
    const source = object(value, shape.map(f => f.name)); return Object.fromEntries(shape.map(f => [f.name, walk(f.value, source[f.name], depth + 1)]));
  };
  const definition = (shape: Definition, value: unknown, depth: number): unknown => {
    if (shape.kind === "record") return fields(shape.fields, value, depth + 1);
    if (shape.kind === "alias") return walk(shape.value, value, depth + 1);
    if (shape.kind === "enum") { require(typeof value === "string" && shape.cases.includes(value)); return value; }
    if (shape.kind === "flags") {
      if (reading) { require(value instanceof Set); return shape.cases.filter(c => value.has(c)); }
      require(Array.isArray(value) && value.every(v => typeof v === "string" && shape.cases.includes(v)) && new Set(value).size === value.length); return new Set(value);
    }
    require(shape.kind === "variant");
    const variant = reading ? (require(value instanceof Variant), { case: value.case, value: value.value }) : object(value, ["case", "value"]);
    const selected = shape.cases.find(c => c.name === variant.case); require(selected, "Unknown variant case.");
    const payload = selected.payload ? walk(selected.payload, variant.value, depth + 1) : (require(variant.value === null), null);
    return reading ? { case: variant.case, value: payload } : new Variant(selected.name, payload);
  };
  const walk = (type: ValueType, value: unknown, depth: number): unknown => {
    require(--work >= 0 && depth <= 32, "Editor value depth/item limit exceeded.");
    switch (type.kind) {
      case "primitive": {
        switch (type.value) {
          case "u64": case "s64": if (reading) { require(typeof value === "bigint"); return value.toString(); } return integer(value);
          case "entity-ref": if (reading) { require(value instanceof Entity && value.scope === world.scope); return value.id.toString(); } return world.entity(integer(value));
          case "blob": if (reading) { require(value instanceof Blob && value.scope === world.scope); return hex(value.key); } return new Blob(world.scope, bytes(value));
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
        if (reading) { require(value instanceof Behaviour && value.entity.scope === world.scope); return { entity: value.entity.id.toString(), typeId: value.typeId }; }
        const source = object(value, ["entity", "typeId"]); require(typeof source.typeId === "string"); return new Behaviour(world.entity(integer(source.entity)), source.typeId);
      }
      case "service-ref": {
        if (reading) { require(value instanceof Service && value.scope === world.scope); return { typeId: value.typeId }; }
        const source = object(value, ["typeId"]); require(typeof source.typeId === "string"); return new Service(world.scope, source.typeId);
      }
      case "list": if (type.value.kind === "primitive" && type.value.value === "u8") { if (reading) { require(value instanceof Uint8Array); return hex(value); } return bytes(value); }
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
      case "stream": throw new ValueError("Live streams cannot be stored in a component.");
    }
  };
  return fields(world.schemas.component(typeId), input, 0);
}
export function formatComponent(world: World, typeId: string, value: unknown): string {
  const text = JSON.stringify(convert(world, true, typeId, value), null, 2); require(text.length <= TEXT_LIMIT, "Component exceeds the editor text limit."); return text;
}
export function parseComponent(world: World, typeId: string, text: string): unknown {
  require(text.length <= TEXT_LIMIT, "Component exceeds the editor text limit.");
  let value: unknown; try { value = JSON.parse(text); } catch { throw new ValueError("Enter valid JSON using the component's schema fields."); }
  const result = convert(world, false, typeId, value); world.codec.encodeComponent(typeId, result); return result;
}
