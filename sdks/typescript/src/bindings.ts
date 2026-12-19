/** Runtime conversions shared by compiler-generated ordinary value classes. */
import { ValueError } from "./errors.js";
import { Schemas } from "./schema.js";
import type { Definition, Field, ReflectionRow, ValueType } from "./schema.js";
import { Behaviour, Blob, CallValueCodec, Entity, Named, Result, Service, Some, ValueCodec, Variant } from "./values.js";
import type { ComponentSnapshot, RequestOptions, Revision, World } from "./client.js";
import type { Query, QueryResult } from "./queries.js";

/** A typed, invocation-local handle. Construction alone grants no routing authority. */
export class Stream<T> {
  declare protected readonly __element: (value: T) => T;
  constructor(readonly id: bigint) {
    require(typeof id === "bigint" && id > 0n && id < 1n << 64n, "invalid stream handle"); Object.freeze(this);
  }
}
export type List<T> = readonly T[];
export type Bytes = Uint8Array;
export type EmptyFields = { readonly [key: string]: never };
export type Flags<T extends string> = ReadonlySet<T>;
export type ConstructorFields<C> = C extends new (fields: infer F) => ValueBinding ? F : never;
export interface BindingType<T extends ValueBinding> {
  readonly TYPE_ID: string;
  readonly PACKAGE_FINGERPRINT: string;
  readonly _bindings: Bindings;
  readonly prototype: T;
}
export type ComponentType<T extends ComponentBinding = ComponentBinding> = BindingType<T>;
interface Entry {
  type: BindingType<ValueBinding>;
  create: (fields: Record<string, unknown>) => ValueBinding;
  fields: Record<string, string>;
  definition: Definition | { kind: "component"; fields: Field[] };
  streaming: boolean;
}
function require(condition: unknown, message = "value does not match generated binding"): asserts condition {
  if (!condition) throw new ValueError(message);
}
function fieldsObject(value: unknown, names: readonly string[]): Record<string, unknown> {
  require(value !== null && typeof value === "object" && !Array.isArray(value));
  require(Object.keys(value).sort().join("\0") === [...names].sort().join("\0"));
  return value as Record<string, unknown>;
}
/** Used by generated constructors; rejects missing/extra fields and freezes the outer value. */
export function initializeValue(target: ValueBinding, fields: unknown, names: readonly string[]): void {
  require(names.length <= 4096);
  const input = fieldsObject(fields, names);
  for (const name of names) Object.defineProperty(target, name, { value: input[name], enumerable: true });
  Object.freeze(target);
}
function owner(value: ValueBinding): Bindings {
  const type = Object.getPrototypeOf(value)?.constructor as BindingType<ValueBinding> | undefined;
  require(type?._bindings instanceof Bindings, "unregistered generated value"); return type._bindings;
}
export abstract class ValueBinding {
  /** Structural conversion; scalar/context validation takes place in encode/fromDynamic/decode. */
  toDynamic(): unknown { return owner(this).toDynamic(this); }
  encode(codec: ValueCodec): Uint8Array { return owner(this).encode(this, codec); }
}
/** Online operations inherited only by generated component Value classes. */
export abstract class ComponentBinding extends ValueBinding {
  declare private readonly __component: void;
  static async get<T extends ComponentBinding>(this: ComponentType<T>, world: World, entity: Entity,
    options: RequestOptions = {}): Promise<ComponentSnapshot<T>> { return await world.getComponent(entity, this, options); }
  set(world: World, entity: Entity, expected?: Revision, options: RequestOptions = {}): Promise<void> {
    const type = Object.getPrototypeOf(this).constructor as ComponentType<this>;
    return world.setComponent(entity, type, this, expected, options);
  }
  static async remove<T extends ComponentBinding>(this: ComponentType<T>, world: World, entity: Entity,
    expected?: Revision, options: RequestOptions = {}): Promise<boolean> { return await world.removeComponent(entity, this, expected, options); }
  static async query<T extends ComponentBinding>(this: ComponentType<T>, world: World,
    query: Omit<Query, "project"> = {}, options: RequestOptions = {}): Promise<QueryResult<readonly [ComponentType<T>]>> {
    require(query !== null && typeof query === "object" && Object.getPrototypeOf(query) === Object.prototype
      && Object.keys(query).every(key => key === "filter" || key === "related"), "invalid generated component query");
    return await world.query({ ...query, project: [this] as const }, options);
  }
}
/** Internal checked generated-column boundary, also used before absent reads/removals. */
export function componentType(value: unknown, codec: ValueCodec): ComponentType {
  require(typeof value === "function" && value.prototype instanceof ComponentBinding, "expected a generated component class");
  const type = value as unknown as ComponentType;
  require(type._bindings instanceof Bindings, "unknown generated component adapter");
  type._bindings.verifyComponent(type, codec); return type;
}

export class Bindings {
  readonly schemas: Schemas;
  #types = new Map<string, Entry>();
  #classes = new Map<object, Entry>();
  #packages: Map<string, { fingerprint: string; dependencies: string[] }>;
  constructor(schemas: Schemas) {
    require(schemas instanceof Schemas); this.schemas = schemas;
    this.#packages = new Map(schemas.packages.map(p => [p.package, {
      fingerprint: schemas.fingerprint(p.package), dependencies: p.dependencies.map(d => d.package),
    }]));
  }
  /** Compose independent generated binding packages without replacing their class ownership. */
  static async forPackage(row: ReflectionRow, dependencies: readonly Bindings[] = []): Promise<Bindings> {
    require(Array.isArray(dependencies) && dependencies.length <= 4096, "invalid generated dependencies");
    const entries = new Map<string, Entry>(), schemas: Schemas[] = [];
    let work = 0;
    // Capture the registries before hashing metadata; later registration on a
    // dependency must not change this composition while it awaits Web Crypto.
    for (const dependency of dependencies) {
      require(dependency instanceof Bindings, "invalid generated dependency binding");
      schemas.push(dependency.schemas);
      for (const [id, entry] of dependency.#types) {
        require(++work <= 32768, "binding dependency work limit");
        const previous = entries.get(id);
        require(!previous || previous === entry, "conflicting generated dependency binding");
        entries.set(id, entry);
      }
    }
    const result = new Bindings(await Schemas.forPackage(row, schemas));
    for (const [id, entry] of entries) {
      result.#types.set(id, entry); result.#classes.set(entry.type, entry);
    }
    return result;
  }
  /** Registers generated value adapters, independently of execution registration. */
  register<T extends ValueBinding>(type: BindingType<T>, create: (fields: Record<string, unknown>) => T,
                                   fields: Record<string, string>): void {
    require(type._bindings === this && typeof create === "function" && !this.#types.has(type.TYPE_ID)
      && !this.#classes.has(type), "duplicate or foreign generated binding");
    require(type.PACKAGE_FINGERPRINT === this.schemas.fingerprint(type.TYPE_ID), "generated fingerprint mismatch");
    const component = this.schemas.declaration(type.TYPE_ID).kind === "component";
    const definition = component ? { kind: "component" as const, fields: this.schemas.component(type.TYPE_ID) }
      : this.schemas.definition(type.TYPE_ID);
    const expected = definition.kind === "component" || definition.kind === "record" ? definition.fields.map(f => f.name) : [];
    require(Object.keys(fields).sort().join("\0") === expected.sort().join("\0"));
    const attributes = Object.values(fields);
    require(new Set(attributes).size === attributes.length && attributes.every(n => typeof n === "string" && n !== "constructor"));
    const entry: Entry = { type, create, fields: { ...fields }, definition, streaming: this.#streaming(definition) };
    this.#types.set(type.TYPE_ID, entry); this.#classes.set(type, entry);
    Object.freeze(type.prototype); Object.freeze(type);
  }
  #streaming(root: ValueType | Definition | { kind: "component"; fields: Field[] }): boolean {
    const todo = [root], seen = new Set<string>(); let work = 0;
    while (todo.length) {
      require(++work <= 32768, "binding schema work limit"); const type = todo.pop()!;
      if (type.kind === "stream") return true;
      if (type.kind === "named") { if (!seen.has(type.value)) { seen.add(type.value); todo.push(this.schemas.definition(type.value)); } }
      else if (type.kind === "record" || type.kind === "component") todo.push(...type.fields.map(f => f.value));
      else if (type.kind === "alias" || type.kind === "list" || type.kind === "option") todo.push(type.value);
      else if (type.kind === "tuple") todo.push(...type.value);
      else if (type.kind === "result") { if (type.value.ok) todo.push(type.value.ok); if (type.value.error) todo.push(type.value.error); }
      else if (type.kind === "variant") for (const c of type.cases) if (c.payload) todo.push(c.payload);
    }
    return false;
  }
  #entry(value: ValueBinding): Entry {
    const entry = this.#classes.get(Object.getPrototypeOf(value)?.constructor);
    require(entry, "value comes from a different generated module"); return entry;
  }
  #type<T extends ValueBinding>(type: BindingType<T>): Entry {
    const entry = this.#classes.get(type); require(entry, "unknown generated class"); return entry;
  }
  #verify(entry: Entry, codec: ValueCodec): void {
    this.verifyContract(entry.type.TYPE_ID, codec);
    require(!entry.streaming, "stream-bearing generated values require a transient call API");
  }
  verifyContract(typeId: string, codec: ValueCodec): void {
    require(codec instanceof ValueCodec); const todo = [typeId.split("/")[0]!], seen = new Set<string>();
    while (todo.length) {
      require(seen.size <= 32768, "binding dependency work limit"); const id = todo.pop()!;
      if (seen.has(id)) continue; seen.add(id);
      const pkg = this.#packages.get(id); require(pkg && codec.schemas.fingerprint(id) === pkg.fingerprint, "generated package fingerprint mismatch");
      todo.push(...pkg.dependencies);
    }
  }
  fromValue(type: ValueType, value: unknown, codec: ValueCodec): unknown {
    codec.encode(type, value); return this.#convert(value, true);
  }
  toValue(value: unknown): unknown { return this.#convert(value, false); }
  /** Explicit transient conversion; ordinary values and component/event APIs stay separate. */
  toCallValue(type: ValueType, value: unknown, codec: ValueCodec): unknown {
    const dynamic = this.#convert(value, false, undefined, type, true);
    new CallValueCodec(codec.schemas, codec.scope, codec.limits, 16).encode(type, dynamic); return dynamic;
  }
  fromCallValue(type: ValueType, value: unknown, codec: ValueCodec): unknown {
    new CallValueCodec(codec.schemas, codec.scope, codec.limits, 16).encode(type, value);
    return this.#convert(value, true, undefined, type, true);
  }
  verifyComponent<T extends ComponentBinding>(type: ComponentType<T>, codec: ValueCodec): void {
    const entry = this.#type(type); require(entry.definition.kind === "component", "expected a component adapter");
    this.#verify(entry, codec);
  }
  encodeComponent<T extends ComponentBinding>(type: ComponentType<T>, value: T, codec: ValueCodec): Uint8Array {
    this.verifyComponent(type, codec);
    require(value instanceof ComponentBinding && Object.getPrototypeOf(value).constructor === type, "wrong generated component class");
    return this.encode(value, codec);
  }
  #encode(entry: Entry, codec: ValueCodec, dynamic: unknown): Uint8Array {
    return entry.definition.kind === "component" ? codec.encodeComponent(entry.type.TYPE_ID, dynamic)
      : codec.encode({ kind: "named", value: entry.type.TYPE_ID }, dynamic);
  }
  encode(value: ValueBinding, codec: ValueCodec): Uint8Array {
    const entry = this.#entry(value); this.#verify(entry, codec); return this.#encode(entry, codec, this.toDynamic(value));
  }
  fromDynamic<T extends ValueBinding>(type: BindingType<T>, value: unknown, codec: ValueCodec): T {
    const entry = this.#type(type); this.#verify(entry, codec);
    this.#encode(entry, codec, value); // Validate scalars, nominal IDs, context and limits before exposing a typed value.
    return (entry.definition.kind === "component" ? this.#convert(value, true, entry) : this.#convert(value, true)) as T;
  }
  decode<T extends ValueBinding>(type: BindingType<T>, codec: ValueCodec, data: Uint8Array): T {
    const entry = this.#type(type); this.#verify(entry, codec);
    const value = entry.definition.kind === "component" ? codec.decodeComponent(entry.type.TYPE_ID, data)
      : codec.decode({ kind: "named", value: entry.type.TYPE_ID }, data);
    return (entry.definition.kind === "component" ? this.#convert(value, true, entry) : this.#convert(value, true)) as T;
  }
  toDynamic(value: ValueBinding): unknown { return this.#convert(value, false); }

  #convert(value: unknown, reading: boolean, component?: Entry, root?: ValueType, transient = false): unknown {
    let items = 0;
    const model = (entry: Entry, value: unknown, depth: number): unknown => {
      require(depth <= 32, "binding depth limit"); const definition = entry.definition;
      let properties: Record<string, unknown>;
      if (definition.kind === "component" || definition.kind === "record") {
        if (reading) require(value !== null && typeof value === "object" && Object.getPrototypeOf(value) === Object.prototype);
        const source = fieldsObject(value, reading ? Object.keys(entry.fields) : Object.values(entry.fields));
        properties = Object.fromEntries(definition.fields.map(field => {
          const attribute = entry.fields[field.name]!;
          return [reading ? attribute : field.name, walk(source[reading ? field.name : attribute], depth + 1, field.value)];
        }));
      } else {
        if (reading && definition.kind === "variant") {
          require(value instanceof Variant);
          properties = { value: { case: value.case, value: walk(value.value, depth + 1, definition.cases.find(c => c.name === value.case)?.payload ?? undefined) } };
        } else {
          const body = reading ? value : fieldsObject(value, ["value"]).value;
          if (!reading && definition.kind === "variant") {
            const variant = fieldsObject(body, ["case", "value"]); require(typeof variant.case === "string");
            return new Variant(variant.case, walk(variant.value, depth + 1, definition.cases.find(c => c.name === variant.case)?.payload ?? undefined));
          }
          properties = { value: walk(body, depth + 1, definition.kind === "alias" ? definition.value : undefined) };
        }
      }
      return reading ? entry.create(properties) : (definition.kind === "component" || definition.kind === "record" ? properties : properties.value);
    };
    const walk = (value: unknown, depth: number, type?: ValueType): unknown => {
      require(depth <= 32 && ++items <= 32768, "binding depth/item limit");
      if (transient && type?.kind === "stream") {
        if (reading) { require(typeof value === "bigint"); return new Stream(value); }
        require(value instanceof Stream, "expected a generated stream handle"); return value.id;
      }
      if (reading && value instanceof Named) {
        const entry = this.#types.get(value.typeId); require(entry && entry.definition.kind !== "component", "unknown generated nominal value");
        return model(entry, value.value, depth + 1);
      }
      if (!reading && value instanceof ValueBinding) {
        const entry = this.#entry(value), data = model(entry, value, depth + 1);
        return entry.definition.kind === "component" ? data : new Named(entry.type.TYPE_ID, data);
      }
      require(!(value instanceof Named) && !(value instanceof ValueBinding), "mixed dynamic/generated value");
      if (value instanceof Some) return new Some(walk(value.value, depth + 1, type?.kind === "option" ? type.value : undefined));
      if (value instanceof Result) return new Result(value.ok, walk(value.value, depth + 1, type?.kind === "result" ? (value.ok ? type.value.ok : type.value.error) ?? undefined : undefined));
      if (value instanceof Variant) return new Variant(value.case, walk(value.value, depth + 1));
      if (Array.isArray(value)) { require(value.length <= 4096); return value.map((v, i) => walk(v, depth + 1, type?.kind === "tuple" ? type.value[i] : type?.kind === "list" ? type.value : undefined)); }
      if (value !== null && typeof value === "object" && Object.getPrototypeOf(value) === Object.prototype) {
        const entries = Object.entries(value); require(entries.length <= 4096);
        return Object.fromEntries(entries.map(([k, v]) => [k, walk(v, depth + 1)]));
      }
      require(value === null || ["number", "bigint", "string", "boolean"].includes(typeof value)
        || value instanceof Uint8Array || value instanceof Set || value instanceof Entity || value instanceof Blob || value instanceof Behaviour || value instanceof Service);
      return value;
    };
    return component ? model(component, value, 0) : walk(value, 0, root);
  }
}
