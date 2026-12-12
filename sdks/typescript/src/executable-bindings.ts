/** Generated stateless contracts reuse the ordinary dynamic call and value codecs. */
import { Bindings } from "./bindings.js";
import type { InvokeOptions, World } from "./client.js";
import { ValueError } from "./errors.js";
import { methods, signature } from "./invocation.js";
import type { Handler } from "./invocation.js";
import type { Entity, ValueCodec } from "./values.js";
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
  bind(implementation: I): Handler {
    if (!implementation || typeof implementation !== "object" || Object.getPrototypeOf(implementation) !== Object.prototype
      || Object.keys(implementation).sort().join("\0") !== [...this.#names.values()].sort().join("\0")) throw new ValueError("expected exact stateless implementation methods");
    const functions = new Map<string, (...args: unknown[]) => unknown>();
    for (const [wire, name] of this.#names) {
      const method = (implementation as Record<string, unknown>)[name];
      if (typeof method !== "function") throw new ValueError("implementation member must be a function"); functions.set(wire, method as (...args: unknown[]) => unknown);
    }
    return async (context, method, arguments_) => {
      this.verify(context.codec); const fn = functions.get(method); if (!fn) throw new ValueError("unknown implementation method");
      const shape = signature(context.codec.schemas, this.typeId, method);
      const typed = this.#bindings.fromValue(shape.parameters, arguments_, context.codec) as unknown[];
      const value = await fn(context, ...typed);
      return methods(context.codec.schemas, this.typeId).get(method)!.result === null ? [] : this.#bindings.toValue(value);
    };
  }
  async invoke(world: World, entity: Entity | undefined, method: string, arguments_: readonly unknown[], options: InvokeOptions): Promise<unknown> {
    const codec = world.codec; this.verify(codec); const shape = signature(codec.schemas, this.typeId, method);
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
  protected async _invoke(method: string, arguments_: readonly unknown[], options: InvokeOptions): Promise<unknown> {
    return await this.#contract.invoke(this.#world, this.#entity, method, arguments_, options);
  }
}
