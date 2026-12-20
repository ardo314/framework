/** Generated stateless contracts reuse the checked ordinary and transient call boundaries. */
import { Bindings } from "./bindings.js";
import type { InvokeOptions, World } from "./client.js";
import { ValueError } from "./errors.js";
import { methods, signature, transientSignature } from "./invocation.js";
import type { Awaitable, CallContext, Handler } from "./invocation.js";
import { GeneratedStreamCall, GeneratedStreamScope } from "./stream-bindings.js";
import type { StreamScope } from "./streams.js";
import { sessionFor } from "./session-control.js";
import type { Entity, ValueCodec } from "./values.js";
/** A generated, already bound implementation. Registration requires the native entry point. */
export class PluginBinding {
  constructor(readonly typeId: string, readonly streaming: boolean, readonly handler: Handler,
              readonly verify: (codec: ValueCodec) => void) { Object.freeze(this); }
}
export interface PluginImplementation { frameworkBinding(): PluginBinding; }
export class ExecutableContract<I> {
  readonly typeId: string; readonly fingerprint: string; #bindings: Bindings; #names: ReadonlyMap<string, string>;
  constructor(bindings: Bindings, typeId: string, fingerprint: string, names: Record<string, string>) {
    const declaration = bindings.schemas.declaration(typeId), actual = methods(bindings.schemas, typeId);
    if (!["behaviour", "service", "system"].includes(declaration.kind) || bindings.schemas.fingerprint(typeId) !== fingerprint
      || Object.keys(names).sort().join("\0") !== [...actual.keys()].sort().join("\0")
      || new Set(Object.values(names)).size !== actual.size || Object.values(names).some(n => typeof n !== "string")) throw new ValueError("invalid generated executable contract");
    this.#bindings = bindings; this.#names = new Map(Object.entries(names)); this.typeId = typeId; this.fingerprint = fingerprint; Object.freeze(this);
  }
  verify(codec: ValueCodec): void {
    this.#bindings.verifyContract(this.typeId, codec);
    if (codec.schemas.fingerprint(this.typeId) !== this.fingerprint) throw new ValueError("generated executable fingerprint mismatch");
  }
  bind(implementation: I): Handler { return this.#bind(implementation, false); }
  bindPlugin(implementation: I): PluginBinding {
    const streaming = [...methods(this.#bindings.schemas, this.typeId).values()].some(member => transientSignature(this.#bindings.schemas, member).streaming);
    return new PluginBinding(this.typeId, streaming, this.#bind(implementation, streaming), codec => this.verify(codec));
  }
  bindInstance(implementation: I): PluginBinding {
    const streaming = [...methods(this.#bindings.schemas, this.typeId).values()].some(member => transientSignature(this.#bindings.schemas, member).streaming);
    return new PluginBinding(this.typeId, streaming, this.#bind(implementation, streaming, true), codec => this.verify(codec));
  }
  bindStreaming(implementation: I): (context: CallContext & { readonly streams: StreamScope | undefined }, method: string, arguments_: readonly unknown[]) => Awaitable<unknown> {
    return this.#bind(implementation, true);
  }
  #bind(implementation: I, streaming: boolean, instance = false): Handler {
    if (!implementation || typeof implementation !== "object" || (!instance && (Object.getPrototypeOf(implementation) !== Object.prototype
      || Object.keys(implementation).sort().join("\0") !== [...this.#names.values()].sort().join("\0")))) throw new ValueError("expected implementation methods");
    const functions = new Map<string, (...args: unknown[]) => unknown>();
    for (const [wire, name] of this.#names) {
      const method = (implementation as Record<string, unknown>)[name];
      if (typeof method !== "function") throw new ValueError("implementation member must be a function");
      const fn = method as (...args: unknown[]) => unknown;
      functions.set(wire, instance ? fn.bind(implementation) : fn);
    }
    return async (context, method, arguments_) => {
      this.verify(context.codec); const fn = functions.get(method); if (!fn) throw new ValueError("unknown implementation method");
      const kind = context.codec.schemas.declaration(this.typeId).kind;
      if ((kind === "behaviour") !== (context.entity !== undefined)) throw new ValueError("invalid implementation entity context");
      const member = methods(context.codec.schemas, this.typeId).get(method)!;
      const shape = streaming ? transientSignature(context.codec.schemas, member) : signature(context.codec.schemas, this.typeId, method);
      if (streaming && "streaming" in shape && shape.streaming) {
        const scope = (context as CallContext & { streams?: StreamScope }).streams;
        if (!scope) throw new ValueError("streaming implementation has no admitted scope");
        const typed = this.#bindings.fromCallValue(shape.parameters, arguments_, context.codec) as unknown[];
        const value = await fn(Object.freeze({ ...context, streams: new GeneratedStreamScope(scope, this.#bindings) }), ...typed);
        if (member.result === null && value !== undefined) throw new ValueError("void handler must return undefined");
        return member.result === null ? [] : this.#bindings.toCallValue(shape.result, value, context.codec);
      }
      const typed = this.#bindings.fromValue(shape.parameters, arguments_, context.codec) as unknown[];
      const value = await fn(context, ...typed);
      if (member.result === null && value !== undefined) throw new ValueError("void handler must return undefined");
      return methods(context.codec.schemas, this.typeId).get(method)!.result === null ? [] : this.#bindings.toValue(value);
    };
  }
  start<T>(world: World, entity: Entity | undefined, method: string, arguments_: readonly unknown[], options: InvokeOptions): GeneratedStreamCall<T> {
    const codec = sessionFor(world).callCodec(world.codec); this.verify(codec); const member = methods(codec.schemas, this.typeId).get(method);
    if (!member) throw new ValueError("unknown concrete method");
    const shape = transientSignature(codec.schemas, member);
    if (!shape.streaming) throw new ValueError("use invoke for ordinary methods");
    const dynamic = this.#bindings.toCallValue(shape.parameters, arguments_, codec) as readonly unknown[];
    const call = world.callable(this.typeId, entity).start(method, dynamic, options);
    return new GeneratedStreamCall<T>(call, this.#bindings, value => {
      try { return (member.result === null ? undefined : this.#bindings.fromCallValue(shape.result, value, codec)) as T; }
      catch (error) { void call.cancel().catch(() => {}); throw error; }
    });
  }
  async invoke(world: World, entity: Entity | undefined, method: string, arguments_: readonly unknown[], options: InvokeOptions): Promise<unknown> {
    const codec = sessionFor(world).callCodec(world.codec); this.verify(codec); const shape = signature(codec.schemas, this.typeId, method);
    const dynamic = this.#bindings.toValue(arguments_) as readonly unknown[];
    const value = await world.callable(this.typeId, entity).call(method, dynamic, options);
    return methods(codec.schemas, this.typeId).get(method)!.result === null ? undefined : this.#bindings.fromValue(shape.result, value, codec);
  }
}
export class GeneratedCallable {
  #world: World; #entity: Entity | undefined; #contract: ExecutableContract<unknown>;
  constructor(world: World, contract: ExecutableContract<unknown>, entity?: Entity) {
    contract.verify(world.codec); world.callable(contract.typeId, entity);
    this.#world = world; this.#entity = entity; this.#contract = contract; Object.freeze(this);
  }
  protected _start<T>(method: string, arguments_: readonly unknown[], options: InvokeOptions): GeneratedStreamCall<T> {
    return this.#contract.start<T>(this.#world, this.#entity, method, arguments_, options);
  }
  protected async _invoke(method: string, arguments_: readonly unknown[], options: InvokeOptions): Promise<unknown> {
    return await this.#contract.invoke(this.#world, this.#entity, method, arguments_, options);
  }
}
