/** Dynamic nominal values and ordinary schema-directed encoding, shared by Node and browsers. */
import { decode, encode, Float, limits } from "./cbor.js";
import type { Limits, Wire } from "./cbor.js";
import { ValueError } from "./errors.js";
import { Schemas } from "./schema.js";
import type { Definition, Field, ValueType } from "./schema.js";

function require(condition: unknown, message = "value does not match exact schema/context"): asserts condition {
  if (!condition) throw new ValueError(message);
}
/** Identity equality isolates references even when numeric world handles are equal. */
export class Scope {
  readonly world: bigint;
  constructor(world: bigint) { require(typeof world === "bigint" && world > 0n && world < 1n << 64n); this.world = world; Object.freeze(this); }
}
export class Entity {
  readonly scope: Scope; readonly id: bigint;
  constructor(scope: Scope, id: bigint) {
    require(scope instanceof Scope && typeof id === "bigint" && id > 0n && id < 1n << 64n);
    this.scope = scope; this.id = id; Object.freeze(this);
  }
}
export class Blob {
  readonly scope: Scope; #key: Uint8Array;
  constructor(scope: Scope, key: Uint8Array) { require(scope instanceof Scope && key instanceof Uint8Array); this.scope = scope; this.#key = new Uint8Array(key); Object.freeze(this); }
  get key(): Uint8Array { return this.#key.slice(); }
}
export class Behaviour {
  readonly entity: Entity; readonly typeId: string;
  constructor(entity: Entity, typeId: string) { require(entity instanceof Entity && typeof typeId === "string"); this.entity = entity; this.typeId = typeId; Object.freeze(this); }
}
export class Service {
  readonly scope: Scope; readonly typeId: string;
  constructor(scope: Scope, typeId: string) { require(scope instanceof Scope && typeof typeId === "string"); this.scope = scope; this.typeId = typeId; Object.freeze(this); }
}
export class Named<T = unknown> {
  readonly typeId: string; readonly value: T;
  constructor(typeId: string, value: T) { require(typeof typeId === "string"); this.typeId = typeId; this.value = value; Object.freeze(this); }
}
export class Some<T = unknown> {
  readonly value: T;
  constructor(value: T) { this.value = value; Object.freeze(this); }
}
export class Result<T = unknown, E = unknown> {
  readonly ok: boolean; readonly value: T | E | null;
  constructor(ok: boolean, value: T | E | null = null) { require(typeof ok === "boolean"); this.ok = ok; this.value = value; Object.freeze(this); }
}
export class Variant<T = unknown> {
  readonly case: string; readonly value: T | null;
  constructor(caseName: string, value: T | null = null) { require(typeof caseName === "string"); this.case = caseName; this.value = value; Object.freeze(this); }
}

export class ValueCodec {
  readonly schemas: Schemas; readonly scope: Scope; readonly limits: Limits;
  constructor(schemas: Schemas, scope: Scope, options: Partial<Limits> = {}) {
    require(schemas instanceof Schemas && scope instanceof Scope);
    this.schemas = schemas; this.scope = scope; this.limits = limits(options); Object.freeze(this);
  }
  encode(type: ValueType, value: unknown): Uint8Array { return encode(this.#convert(type, value, false) as Wire, this.limits); }
  decode(type: ValueType, data: Uint8Array): unknown { return this.#convert(type, decode(data, this.limits), true); }
  encodeComponent(typeId: string, value: unknown): Uint8Array {
    return encode(this.#convert({ kind: "record", fields: this.schemas.component(typeId) }, value, false) as Wire, this.limits);
  }
  decodeComponent(typeId: string, data: Uint8Array): Record<string, unknown> {
    return this.#convert({ kind: "record", fields: this.schemas.component(typeId) }, decode(data, this.limits), true) as Record<string, unknown>;
  }

  #convert(root: ValueType | Definition, value: unknown, reading: boolean): unknown {
    let items = 0;
    const sequence = (v: unknown, size?: number): unknown[] => {
      require(Array.isArray(v) && v.length <= this.limits.maxArray && (size === undefined || v.length === size)); return v;
    };
    const integer = (v: unknown, bits = 64, signed = false): bigint => {
      require(typeof v === "bigint"); const width = BigInt(bits);
      require(v >= (signed ? -(1n << (width - 1n)) : 0n) && v < 1n << (width - (signed ? 1n : 0n))); return v;
    };
    const record = (fields: Field[], v: unknown, depth: number): unknown => {
      require(fields.length <= this.limits.maxArray);
      if (reading) {
        const parts = sequence(v, fields.length), result: Record<string, unknown> = {};
        fields.forEach((f, i) => { Object.defineProperty(result, f.name, { value: walk(f.value, parts[i], depth + 1), enumerable: true, writable: true, configurable: true }); });
        return result;
      }
      require(v !== null && typeof v === "object" && !Array.isArray(v));
      require(Object.keys(v).sort().join("\0") === fields.map(f => f.name).sort().join("\0"));
      return fields.map(f => walk(f.value, (v as Record<string, unknown>)[f.name], depth + 1));
    };
    const payload = (index: number, ty: ValueType | null, v: unknown, depth: number): unknown => {
      if (reading) { const parts = sequence(v, ty === null ? 1 : 2); return ty === null ? null : walk(ty, parts[1], depth + 1); }
      if (ty === null) { require(v === null); return [BigInt(index)]; }
      return [BigInt(index), walk(ty, v, depth + 1)];
    };
    const concrete = (id: string, expected: string, kind: "behaviour" | "service"): void => {
      require(this.schemas.declaration(id).kind === kind && this.schemas.implements(id, expected));
    };
    const walk = (ty: ValueType | Definition, v: unknown, depth: number): unknown => {
      require(depth <= this.limits.maxDepth && ++items <= this.limits.maxItems, "value depth/item limit");
      require(ty !== null && typeof ty === "object");
      switch (ty.kind) {
        case "named": {
          const definition = this.schemas.definition(ty.value);
          if (reading) return new Named(ty.value, walk(definition, v, depth + 1));
          require(v instanceof Named && v.typeId === ty.value); return walk(definition, v.value, depth + 1);
        }
        case "alias": return walk(ty.value, v, depth + 1);
        case "record": return record(ty.fields, v, depth);
        case "enum":
          if (reading) { const index = Number(integer(v)); require(index < ty.cases.length); return ty.cases[index]; }
          require(typeof v === "string" && ty.cases.includes(v)); return BigInt(ty.cases.indexOf(v));
        case "flags":
          if (reading) {
            const indexes = sequence(v).map(i => Number(integer(i))); require(indexes.every((i, n) => i < ty.cases.length && (n === 0 || indexes[n - 1]! < i)));
            return new Set(indexes.map(i => ty.cases[i]!));
          }
          require(v instanceof Set && v.size <= ty.cases.length && [...v].every(c => typeof c === "string" && ty.cases.includes(c)));
          return ty.cases.flatMap((c, i) => v.has(c) ? [BigInt(i)] : []);
        case "variant": {
          if (reading) {
            const parts = sequence(v); require(parts.length > 0); const index = Number(integer(parts[0])); require(index < ty.cases.length);
            const c = ty.cases[index]!; return new Variant(c.name, payload(index, c.payload, parts, depth));
          }
          require(v instanceof Variant); const index = ty.cases.findIndex(c => c.name === v.case); require(index >= 0);
          return payload(index, ty.cases[index]!.payload, v.value, depth);
        }
        case "list":
          if (ty.value.kind === "primitive" && ty.value.value === "u8") {
            if (v instanceof Uint8Array) { require(v.length <= this.limits.maxBytes); return new Uint8Array(v); }
            require(!reading); return Uint8Array.from(sequence(v).map(n => { require(typeof n === "number" && Number.isInteger(n) && n >= 0 && n <= 255); return n; }));
          }
          return sequence(v).map(x => walk(ty.value, x, depth + 1));
        case "tuple": return sequence(v, ty.value.length).map((x, i) => walk(ty.value[i]!, x, depth + 1));
        case "option":
          if (reading) { const parts = sequence(v); require(parts.length <= 1); return parts.length === 0 ? null : new Some(walk(ty.value, parts[0], depth + 1)); }
          if (v === null) return []; require(v instanceof Some); return [walk(ty.value, v.value, depth + 1)];
        case "result": {
          if (reading) {
            const parts = sequence(v); require(parts.length > 0); const tag = integer(parts[0]); require(tag === 0n || tag === 1n);
            return new Result(tag === 0n, payload(Number(tag), tag === 0n ? ty.value.ok : ty.value.error, parts, depth));
          }
          require(v instanceof Result); return payload(v.ok ? 0 : 1, v.ok ? ty.value.ok : ty.value.error, v.value, depth);
        }
        case "behaviour-ref": {
          let entity: Entity, id: string;
          if (reading) { const parts = sequence(v, 2); entity = new Entity(this.scope, integer(parts[0])); require(typeof parts[1] === "string"); id = parts[1]; }
          else { require(v instanceof Behaviour && v.entity.scope === this.scope); entity = v.entity; id = v.typeId; }
          concrete(id, ty.value, "behaviour"); return reading ? new Behaviour(entity, id) : [entity.id, id];
        }
        case "service-ref": {
          let id: string;
          if (reading) { require(typeof v === "string"); id = v; }
          else { require(v instanceof Service && v.scope === this.scope); id = v.typeId; }
          concrete(id, ty.value, "service"); return reading ? new Service(this.scope, id) : id;
        }
        case "stream": throw new ValueError("ordinary values cannot contain live streams");
        case "primitive": {
          const kind = ty.value;
          if (/^[us](8|16|32|64)$/.test(kind)) {
            const bits = Number(kind.slice(1)); let n: bigint;
            if (reading || bits === 64) n = integer(v, bits, kind[0] === "s");
            else { require(typeof v === "number" && Number.isSafeInteger(v)); n = integer(BigInt(v), bits, kind[0] === "s"); }
            return reading ? (bits === 64 ? n : Number(n)) : n;
          }
          if (kind === "bool") { require(typeof v === "boolean"); return v; }
          if (kind === "f32" || kind === "f64") {
            const width = kind === "f32" ? 32 : 64;
            if (reading) { require(v instanceof Float && v.width === width); return v.value; }
            require(typeof v === "number"); return new Float(width, v);
          }
          if (kind === "string" || kind === "char") {
            require(typeof v === "string"); if (kind === "char") require([...v].length === 1 && !/[\uD800-\uDFFF]/u.test(v)); return v;
          }
          if (kind === "entity-ref") { if (reading) return new Entity(this.scope, integer(v)); require(v instanceof Entity && v.scope === this.scope); return v.id; }
          if (kind === "blob") { if (reading) { require(v instanceof Uint8Array); return new Blob(this.scope, v); } require(v instanceof Blob && v.scope === this.scope); return v.key; }
          throw new ValueError("unsupported primitive");
        }
        default: throw new ValueError("unknown schema value kind");
      }
    };
    try { return walk(root, value, 0); }
    catch (error) { if (error instanceof ValueError) throw error; throw new ValueError("invalid schema or value structure"); }
  }
}
