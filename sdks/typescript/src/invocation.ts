/** Ordinary concrete invocation shared by Node and browsers. */
import type { InvokeOptions, World } from "./client.js";
import { ValueError } from "./errors.js";
import { array, bytes, check } from "./protocol.js";
import { sessionFor } from "./session-control.js";
import type { Schemas, Member, ValueType, Definition } from "./schema.js";
import { Entity } from "./values.js";
import type { ValueCodec } from "./values.js";
import { EventSource } from "./events.js";
import type { StreamCall } from "./streams.js";
export type FunctionMember = Extract<Member, { kind: "function" }>;
export interface CallContext {
  readonly world: World; readonly codec: ValueCodec; readonly entity: Entity | undefined;
  readonly concrete: string; readonly signal: AbortSignal; readonly deadlineMs: number;
}
export interface BehaviourContext extends CallContext { readonly entity: Entity; }
export interface ServiceContext extends CallContext { readonly entity: undefined; }
export type Awaitable<T> = T | Promise<T>;
export type Handler = (context: CallContext, method: string, arguments_: readonly unknown[]) => Awaitable<unknown>;
export function methods(schemas: Schemas, concrete: string): ReadonlyMap<string, FunctionMember> {
  const todo = [concrete], seen = new Set<string>(), result = new Map<string, FunctionMember>(); let work = 0;
  while (todo.length) {
    if (++work + todo.length > 32768) throw new ValueError("callable inheritance work limit");
    const id = todo.pop()!; if (seen.has(id)) continue; seen.add(id);
    const declaration = schemas.declaration(id);
    for (const member of declaration.members) {
      if (++work > 32768) throw new ValueError("callable schema work limit");
      if (member.kind === "function" && !result.has(member.name)) result.set(member.name, member);
    }
    todo.push(...declaration.implements);
  }
  return result;
}
function streaming(schemas: Schemas, roots: readonly (ValueType | Definition)[]): boolean {
  const todo = [...roots], seen = new Set<string>(); let work = 0;
  while (todo.length) {
    if (++work + todo.length > 32768) throw new ValueError("call schema work limit"); const type = todo.pop()!;
    if (type.kind === "stream") return true;
    if (type.kind === "named") { if (!seen.has(type.value)) { seen.add(type.value); todo.push(schemas.definition(type.value)); } }
    else if (type.kind === "record") todo.push(...type.fields.map(f => f.value));
    else if (type.kind === "alias" || type.kind === "list" || type.kind === "option") todo.push(type.value);
    else if (type.kind === "tuple") todo.push(...type.value);
    else if (type.kind === "result") { if (type.value.ok) todo.push(type.value.ok); if (type.value.error) todo.push(type.value.error); }
    else if (type.kind === "variant") for (const c of type.cases) if (c.payload) todo.push(c.payload);
  }
  return false;
}
export function ordinary(schemas: Schemas, roots: readonly (ValueType | Definition)[]): void {
  if (streaming(schemas, roots)) throw new ValueError("stream-bearing contracts require the transient call API");
}
export function signature(schemas: Schemas, concrete: string, method: string): { parameters: ValueType; result: ValueType } {
  const member = methods(schemas, concrete).get(method); if (!member) throw new ValueError("unknown concrete method");
  return functionSignature(schemas, member);
}
export function functionSignature(schemas: Schemas, member: FunctionMember): { parameters: ValueType; result: ValueType } {
  const shape = transientSignature(schemas, member);
  if (shape.streaming) throw new ValueError("stream-bearing contracts require the transient call API"); return shape;
}
export function transientSignature(schemas: Schemas, member: FunctionMember): { parameters: ValueType; result: ValueType; streaming: boolean } {
  const parameters: ValueType = { kind: "tuple", value: member.parameters.map(p => p.value) };
  const result: ValueType = member.result ?? { kind: "tuple", value: [] };
  return { parameters, result, streaming: streaming(schemas, [parameters, result]) };
}
export class Callable {
  readonly world: World; readonly concrete: string; readonly entity: Entity | undefined;
  constructor(world: World, concrete: string, entity?: Entity) {
    sessionFor(world); const kind = world.schemas.declaration(concrete).kind;
    if ((kind !== "behaviour" && kind !== "service") || (kind === "behaviour") !== (entity !== undefined)
      || (entity !== undefined && (!(entity instanceof Entity) || entity.scope !== world.scope))) throw new ValueError("invalid concrete callable context");
    this.world = world; this.concrete = concrete; this.entity = entity; Object.freeze(this);
  }
  event(name: string, contract?: string): EventSource { return new EventSource(this, name, contract); }
  start(method: string, arguments_: readonly unknown[] = [], options: InvokeOptions = {}): StreamCall {
    const codec = this.world.codec, member = methods(codec.schemas, this.concrete).get(method);
    if (!member) throw new ValueError("unknown concrete method");
    const parameters: ValueType = { kind: "tuple", value: member.parameters.map(p => p.value) }, result = member.result ?? { kind: "tuple", value: [] } as ValueType;
    if (!streaming(codec.schemas, [parameters, result])) throw new ValueError("use call() for ordinary methods");
    return sessionFor(this.world).streams.start(this.world, this.concrete, this.entity, method, parameters, result, arguments_, options);
  }
  async call(method: string, arguments_: readonly unknown[] = [], options: InvokeOptions = {}): Promise<unknown> {
    const codec = sessionFor(this.world).callCodec(this.world.codec), shape = signature(codec.schemas, this.concrete, method), deadline = options.deadlineMs ?? 30000;
    if (!Number.isSafeInteger(deadline) || deadline < 1 || deadline > 0xffffffff) throw new ValueError("invalid invocation deadline");
    const payload = codec.encode(shape.parameters, arguments_), session = sessionFor(this.world), handle = this.world.scope.world;
    let result: unknown;
    await session.request(handle, 20, [this.entity ? 0n : 1n, this.entity ? [this.entity.id] : [], this.concrete,
      codec.schemas.fingerprint(this.concrete), method, payload, BigInt(deadline)], options, body => {
      result = codec.decode(shape.result, bytes(array(body, 1)[0]));
    }, false, id => {
      // Cancellation has reserved admission, even when every ordinary slot is full.
      void session.request(handle, 21, [id], {}, body => check(typeof body === "boolean"), true).catch(() => session.close());
    });
    return result;
  }
}
