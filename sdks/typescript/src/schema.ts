/** Exact, validated and detached canonical reflection. Loading is asynchronous for Web Crypto. */
import { limits, textBytes, utf8 } from "./cbor.js";
import type { Limits } from "./cbor.js";
import { ValueError } from "./errors.js";

export const PRIMITIVES = ["bool", "u8", "u16", "u32", "u64", "s8", "s16", "s32", "s64",
  "f32", "f64", "char", "string", "entity-ref", "blob"] as const;
export type Primitive = typeof PRIMITIVES[number];
export type ValueType =
  | { kind: "primitive"; value: Primitive }
  | { kind: "named" | "behaviour-ref" | "service-ref"; value: string }
  | { kind: "list" | "option" | "stream"; value: ValueType }
  | { kind: "tuple"; value: ValueType[] }
  | { kind: "result"; value: { ok: ValueType | null; error: ValueType | null } };
export interface Field { name: string; value: ValueType }
export type Definition = { kind: "record"; fields: Field[] } | { kind: "alias"; value: ValueType }
  | { kind: "enum" | "flags"; cases: string[] }
  | { kind: "variant"; cases: { name: string; payload: ValueType | null }[] };
export type Member = (Definition & { name: string }) | { kind: "field"; name: string; value: ValueType }
  | { kind: "function"; name: string; parameters: Field[]; result: ValueType | null }
  | { kind: "event"; name: string; payload: ValueType };
export interface Declaration {
  id: string; name: string; kind: "type" | "component" | "interface" | "behaviour" | "service" | "system" | "relationship";
  implements: string[]; members: Member[];
}
export interface CanonicalSchema {
  format: "framework-schema-ir-v0.1"; package: string;
  dependencies: { package: string; fingerprint: string }[]; declarations: Declaration[];
}
export type ReflectionRow = readonly [packageId: string, fingerprint: string, canonicalBytes: Uint8Array];

function require(condition: unknown, message = "invalid reflection artifact"): asserts condition {
  if (!condition) throw new ValueError(message);
}
function object(value: unknown, keys: string[]): Record<string, unknown> {
  require(value !== null && typeof value === "object" && !Array.isArray(value) && Object.getPrototypeOf(value) === Object.prototype);
  require(Object.keys(value).sort().join("\0") === [...keys].sort().join("\0"));
  return value as Record<string, unknown>;
}
function array(value: unknown, bound: Limits): unknown[] {
  require(Array.isArray(value) && value.length <= bound.maxArray); return value;
}
function name(value: unknown): asserts value is string {
  require(typeof value === "string" && /^[a-z][a-z0-9]*(?:-[a-z][a-z0-9]*)*$/.test(value));
}
const PACKAGE = /^([a-z][a-z0-9]*(?:-[a-z][a-z0-9]*)*):([a-z][a-z0-9]*(?:-[a-z][a-z0-9]*)*)@(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;
const HASH = /^sha256:[0-9a-f]{64}$/;
function packageId(value: unknown): asserts value is string {
  require(typeof value === "string"); const match = PACKAGE.exec(value); require(match);
  for (const part of match.slice(3, 6)) require(part && (part.length < 20 || (part.length === 20 && part <= "18446744073709551615")));
  require(!match[6] || match[6].split(".").every(part => !/^[0-9]+$/.test(part) || part === "0" || part[0] !== "0"));
}
/** Internal metadata checks shared by reflection and compiler-source responses. */
export function packageMetadata(id: unknown, fingerprint: unknown): readonly [string, string] {
  packageId(id); require(typeof fingerprint === "string" && HASH.test(fingerprint)); return [id, fingerprint];
}

/** Canonical serializer for compiler metadata, bounded before concatenation. */
function canonical(value: unknown, bound: Limits): string {
  const parts: string[] = []; let bytes = 0, items = 0;
  function put(text: string): void {
    bytes += textBytes(text).length;
    require(bytes <= bound.maxBytes, "reflection byte limit"); parts.push(text);
  }
  function visit(v: unknown, depth: number): void {
    require(depth <= bound.maxDepth && ++items <= bound.maxItems, "reflection work limit");
    if (v === null) put("null");
    else if (typeof v === "string") {
      require(v.length <= bound.maxString, "reflection string limit"); put(JSON.stringify(v));
    } else if (Array.isArray(v)) {
      array(v, bound); put("[");
      v.forEach((child, i) => { if (i) put(","); visit(child, depth + 1); }); put("]");
    } else {
      require(v !== null && typeof v === "object" && Object.getPrototypeOf(v) === Object.prototype);
      const entries = Object.entries(v).sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
      require(entries.length <= bound.maxArray); put("{");
      entries.forEach(([key, child], i) => {
        require(key.length <= bound.maxString); if (i) put(","); put(JSON.stringify(key)); put(":"); visit(child, depth + 1);
      }); put("}");
    }
  }
  visit(value, 0); return parts.join("");
}
function acyclic(graph: Map<string, Set<string>>): void {
  const active = new Set<string>(), done = new Set<string>();
  for (const root of graph.keys()) {
    const stack: [string, boolean][] = [[root, false]];
    while (stack.length) {
      const [node, leaving] = stack.pop()!;
      if (leaving) { active.delete(node); done.add(node); continue; }
      if (done.has(node)) continue;
      require(!active.has(node), "cyclic reflection graph"); active.add(node); stack.push([node, true]);
      for (const target of graph.get(node) ?? []) stack.push([target, false]);
    }
  }
}

export class Schemas {
  #packages = new Map<string, { fingerprint: string; schema: CanonicalSchema; canonicalBytes: Uint8Array }>();
  #declarations = new Map<string, Declaration>();
  #definitions = new Map<string, Definition>();
  private constructor() {}

  /** Compose one generated package with previously validated dependency graphs. */
  static async forPackage(row: ReflectionRow, dependencies: readonly Schemas[]): Promise<Schemas> {
    const bound = limits(), rows = new Map<string, ReflectionRow>();
    require(Array.isArray(row) && row.length === 3, "invalid generated package row");
    packageMetadata(row[0], row[1]);
    array(dependencies, bound);
    let work = 0, total = 0;
    for (const dependency of dependencies) {
      require(dependency instanceof Schemas, "invalid generated dependency");
      for (const [id, { fingerprint, canonicalBytes }] of dependency.#packages) {
        require(++work <= bound.maxItems, "reflection work limit");
        const previous = rows.get(id);
        if (previous) require(previous[1] === fingerprint, "conflicting generated dependency fingerprint");
        else {
          total += canonicalBytes.length;
          require(total <= bound.maxBytes && rows.size < bound.maxArray, "reflection composition limit");
          rows.set(id, [id, fingerprint, canonicalBytes]);
        }
      }
    }
    require(!rows.has(row[0]), "duplicate generated root package");
    return await Schemas.fromRows([...rows.values(), row], bound);
  }

  /** Load the compiler's linked JSON bundle, checking the same canonical fingerprints as reflection rows. */
  static async fromBundle(bundle: unknown, options: Partial<Limits> = {}): Promise<Schemas> {
    try {
      const bound = limits(options), input = object(bundle, ["format", "packages"]);
      require(input.format === "framework-schema-bundle-v0.1");
      const rows: ReflectionRow[] = []; let total = 0;
      for (const item of array(input.packages, bound)) {
        const row = object(item, ["schema", "fingerprint"]), schema = object(row.schema, ["format", "package", "dependencies", "declarations"]);
        require(typeof schema.package === "string" && typeof row.fingerprint === "string");
        const data = textBytes(canonical(row.schema, bound)); total += data.length;
        require(total <= bound.maxBytes, "reflection byte limit"); rows.push([schema.package, row.fingerprint, data]);
      }
      return await Schemas.fromRows(rows, bound);
    } catch (error) { if (error instanceof ValueError) throw error; throw new ValueError("invalid reflection bundle"); }
  }

  /** Validate and copy all input before the first digest await, preventing mutable-input races. */
  static async fromRows(rows: readonly ReflectionRow[], options: Partial<Limits> = {}): Promise<Schemas> {
    try {
      const bound = limits(options); array(rows, bound); let total = 0;
      const input = rows.map(row => {
        require(Array.isArray(row) && row.length === 3);
        const [id, fingerprint, data] = row;
        packageMetadata(id, fingerprint);
        require(data instanceof Uint8Array); total += data.length;
        require(total <= bound.maxBytes, "reflection byte limit"); return [id, fingerprint, new Uint8Array(data)] as const;
      });
      const result = new Schemas();
      for (const [id, fingerprint, data] of input) {
        require(!result.#packages.has(id), "duplicate package identity");
        const text = utf8(data), schema: unknown = JSON.parse(text);
        require(canonical(schema, bound) === text, "reflection bytes are not canonical");
        const root = object(schema, ["format", "package", "dependencies", "declarations"]);
        require(root.format === "framework-schema-ir-v0.1" && root.package === id);
        const prefix = textBytes("framework-schema-sha256-v0.1\0"), hashInput = new Uint8Array(prefix.length + data.length);
        hashInput.set(prefix); hashInput.set(data, prefix.length);
        const hash = new Uint8Array(await globalThis.crypto.subtle.digest("SHA-256", hashInput));
        require(fingerprint === "sha256:" + Array.from(hash, byte => byte.toString(16).padStart(2, "0")).join(""), "reflection fingerprint mismatch");
        // Full structural/link validation follows after all exact packages are present.
        result.#packages.set(id, { fingerprint, schema: schema as CanonicalSchema, canonicalBytes: data });
      }
      result.#validate(bound); return result;
    } catch (error) { if (error instanceof ValueError) throw error; throw new ValueError("invalid reflection artifact"); }
  }

  #validate(bound: Limits): void {
    const packages = new Map<string, Set<string>>(), inheritance = new Map<string, Set<string>>(), values = new Map<string, Set<string>>();
    let work = 0;
    const tick = (): void => { require(++work <= bound.maxItems, "reflection work limit"); };
    for (const [id, { schema }] of this.#packages) {
      const dependencies = new Set<string>(); packages.set(id, dependencies);
      for (const raw of array(schema.dependencies, bound)) {
        tick(); const dep = object(raw, ["package", "fingerprint"]);
        require(typeof dep.package === "string" && dep.package !== id && !dependencies.has(dep.package));
        require(this.#packages.get(dep.package)?.fingerprint === dep.fingerprint, "dependency fingerprint mismatch"); dependencies.add(dep.package);
      }
      for (const raw of array(schema.declarations, bound)) {
        tick(); const d = object(raw, ["id", "name", "kind", "implements", "members"]);
        name(d.name); require(d.id === id + "/" + d.name && !this.#declarations.has(d.id as string));
        require(["type", "component", "interface", "behaviour", "service", "system", "relationship"].includes(String(d.kind)));
        const declaration = raw as Declaration; this.#declarations.set(declaration.id, declaration);
        if (d.kind === "type") require(declaration.members.length === 1 && declaration.members[0]?.name === declaration.name && declaration.implements.length === 0);
        const names = new Set<string>();
        for (const member of array(d.members, bound)) {
          tick(); require(member !== null && typeof member === "object");
          const m = member as Member; name(m.name); require(!names.has(m.name)); names.add(m.name);
          if (["record", "alias", "enum", "flags", "variant"].includes(m.kind)) {
            require(d.kind === "type"); const key = declaration.id;
            this.#definitions.set(key, m as Definition); values.set(key, new Set());
          }
        }
      }
    }
    const reference = (target: string, owner: string): void => {
      require(typeof target === "string"); const pkg = target.split("/")[0]!;
      require(pkg === owner || packages.get(owner)?.has(pkg), "undeclared package dependency");
    };
    const type = (raw: unknown, owner: string, edges: Set<string>, depth = 0): void => {
      tick(); require(depth <= bound.maxDepth, "schema type depth limit"); const t = object(raw, ["kind", "value"]);
      if (t.kind === "primitive") require(PRIMITIVES.includes(t.value as Primitive));
      else if (t.kind === "named") { reference(t.value as string, owner); require(this.#definitions.has(t.value as string)); edges.add(t.value as string); }
      else if (t.kind === "behaviour-ref" || t.kind === "service-ref") {
        reference(t.value as string, owner); const target = this.#declarations.get(t.value as string);
        require(target && ["interface", t.kind === "behaviour-ref" ? "behaviour" : "service"].includes(target.kind));
      } else if (["list", "option", "stream"].includes(String(t.kind))) type(t.value, owner, edges, depth + 1);
      else if (t.kind === "tuple") for (const child of array(t.value, bound)) type(child, owner, edges, depth + 1);
      else if (t.kind === "result") {
        const arms = object(t.value, ["ok", "error"]);
        for (const child of [arms.ok, arms.error]) if (child !== null) type(child, owner, edges, depth + 1);
      } else require(false, "unknown schema value kind");
    };
    const fields = (raw: unknown, owner: string, edges: Set<string>): void => {
      const seen = new Set<string>();
      for (const item of array(raw, bound)) { tick(); const f = object(item, ["name", "value"]); name(f.name); require(!seen.has(f.name)); seen.add(f.name); type(f.value, owner, edges); }
    };
    for (const [id, d] of this.#declarations) {
      const owner = id.split("/")[0]!, edges = new Set<string>(); inheritance.set(id, edges);
      for (const contract of array(d.implements, bound)) {
        tick(); require(typeof contract === "string"); reference(contract, owner);
        require(["interface", "behaviour", "service"].includes(d.kind) && this.#declarations.get(contract)?.kind === "interface" && !edges.has(contract)); edges.add(contract);
      }
      for (const raw of d.members) {
        const m = raw as unknown as Record<string, unknown>, links = values.get(d.kind === "type" ? id : id + "/" + raw.name) ?? new Set<string>();
        if (m.kind === "record") { object(m, ["kind", "name", "fields"]); fields(m.fields, owner, links); }
        else if (m.kind === "alias" || m.kind === "field") {
          object(m, ["kind", "name", "value"]); if (m.kind === "field") require(d.kind === "component"); type(m.value, owner, links);
        } else if (m.kind === "enum" || m.kind === "flags") {
          object(m, ["kind", "name", "cases"]); const cases = array(m.cases, bound); require(m.kind === "flags" || cases.length > 0);
          const seen = new Set<string>(); for (const c of cases) { tick(); name(c); require(!seen.has(c)); seen.add(c); }
        } else if (m.kind === "variant") {
          object(m, ["kind", "name", "cases"]); const seen = new Set<string>(), cases = array(m.cases, bound); require(cases.length > 0);
          for (const rawCase of cases) { tick(); const c = object(rawCase, ["name", "payload"]); name(c.name); require(!seen.has(c.name)); seen.add(c.name); if (c.payload !== null) type(c.payload, owner, links); }
        } else if (m.kind === "function") {
          object(m, ["kind", "name", "parameters", "result"]); require(["interface", "behaviour", "service"].includes(d.kind)); fields(m.parameters, owner, links); if (m.result !== null) type(m.result, owner, links);
        } else if (m.kind === "event") {
          object(m, ["kind", "name", "payload"]); require(["interface", "behaviour", "service"].includes(d.kind)); type(m.payload, owner, links);
        } else require(false, "unknown schema member kind");
      }
    }
    acyclic(packages); acyclic(inheritance); acyclic(values);
    // Stream-bearing signatures are valid reflection, but stored components and
    // application event payloads may never conceal execution-local handles.
    const stored = (root: ValueType): void => {
      const todo: (ValueType | Definition)[] = [root], seen = new Set<string>();
      while (todo.length) {
        tick(); const t = todo.pop()!; require(t.kind !== "stream", "stored/event stream type");
        if (t.kind === "named") { if (!seen.has(t.value)) { seen.add(t.value); todo.push(this.#definitions.get(t.value)!); } }
        else if (t.kind === "record") todo.push(...t.fields.map(f => f.value));
        else if (t.kind === "alias" || t.kind === "option" || t.kind === "list") todo.push(t.value);
        else if (t.kind === "tuple") todo.push(...t.value);
        else if (t.kind === "result") { if (t.value.ok) todo.push(t.value.ok); if (t.value.error) todo.push(t.value.error); }
        else if (t.kind === "variant") for (const c of t.cases) if (c.payload) todo.push(c.payload);
      }
    };
    for (const d of this.#declarations.values()) for (const m of d.members) {
      if (m.kind === "field") stored(m.value);
      else if (m.kind === "event") stored(m.payload);
    }
  }

  fingerprint(identity: string): string {
    require(typeof identity === "string"); const pkg = this.#packages.get(identity.split("/")[0]!);
    require(pkg, "unknown exact package"); return pkg.fingerprint;
  }
  get packages(): CanonicalSchema[] { return structuredClone(Array.from(this.#packages.values(), p => p.schema)); }
  declaration(id: string): Declaration { const d = this.#declarations.get(id); require(d, "unknown declaration"); return structuredClone(d); }
  definition(id: string): Definition { const d = this.#definitions.get(id); require(d, "unknown value definition"); return structuredClone(d); }
  component(id: string): Field[] {
    const d = this.declaration(id); require(d.kind === "component", "expected component");
    return d.members.map(m => { require(m.kind === "field"); return { name: m.name, value: m.value }; });
  }
  implements(concrete: string, expected: string): boolean {
    this.declaration(expected); const seen = new Set<string>(), todo = [concrete];
    while (todo.length) { const id = todo.pop()!; if (id === expected) return true; if (!seen.has(id)) { seen.add(id); todo.push(...this.declaration(id).implements); } }
    return false;
  }
}
