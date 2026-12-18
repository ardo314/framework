import type { CallContext } from "./invocation.js";
/** Exact concrete event addresses with an explicitly selected contract view. */
import { Bindings } from "./bindings.js";
import type { Wire } from "./cbor.js";
import type { RequestOptions, World } from "./client.js";
import { ValueError } from "./errors.js";
import { Callable, ordinary } from "./invocation.js";
import type { Schemas, ValueType } from "./schema.js";
import { sessionFor } from "./session-control.js";
import type { EventSubscription } from "./subscriptions.js";
import type { Entity, ValueCodec } from "./values.js";

function ancestors(schemas: Schemas, root: string): readonly string[] {
  const todo = [root], seen = new Set<string>(); let work = 0;
  while (todo.length) {
    if (++work + todo.length > 32768) throw new ValueError("event inheritance work limit");
    const id = todo.pop()!; if (seen.has(id)) continue; seen.add(id);
    const declaration = schemas.declaration(id); work += declaration.members.length;
    if (work > 32768) throw new ValueError("event schema work limit"); todo.push(...declaration.implements);
  }
  return [...seen];
}
function payloadType(schemas: Schemas, contract: string, name: string): ValueType {
  if (typeof name !== "string") throw new ValueError("invalid event name");
  for (const id of ancestors(schemas, contract)) {
    const member = schemas.declaration(id).members.find(m => m.name === name && m.kind === "event");
    if (member?.kind === "event") { ordinary(schemas, [member.payload]); return member.payload; }
  }
  throw new ValueError("unknown event in selected contract");
}
interface EventState { world: World; codec: ValueCodec; body: Wire; payload: ValueType; bindings?: Bindings; }
const sources = new WeakMap<object, EventState>();
/** Internal native publication bridge; not re-exported from the package. */
export function eventState<T>(source: EventSource<T>): EventState {
  const state = sources.get(source); if (!state) throw new ValueError("expected an SDK event source"); return state;
}
export function eventBytes<T>(source: EventSource<T>, value: unknown): Uint8Array {
  const state = eventState(source), dynamic = state.bindings ? state.bindings.toValue(value) : value;
  const data = state.codec.encode(state.payload, dynamic);
  if (data.length > Math.min(256 * 1024, Math.floor(state.codec.limits.maxBytes / 2))) throw new ValueError("event payload byte limit");
  return data;
}
export class EventSource<T = unknown> {
  readonly world: World; readonly concrete: string; readonly contract: string; readonly name: string; readonly entity: Entity | undefined;
  constructor(target: Callable, name: string, contract?: string) {
    if (!(target instanceof Callable)) throw new ValueError("expected a concrete callable event target");
    const codec = target.world.codec;
    contract = contract === undefined ? target.concrete : contract;
    if (!ancestors(codec.schemas, target.concrete).includes(contract)) throw new ValueError("unrelated event contract");
    const payload = payloadType(codec.schemas, contract, name);
    this.world = target.world; this.concrete = target.concrete; this.contract = contract; this.name = name; this.entity = target.entity;
    sources.set(this, { world: target.world, codec, payload, body: [target.entity ? 0n : 1n, target.entity ? [target.entity.id] : [],
      target.concrete, codec.schemas.fingerprint(target.concrete), contract, codec.schemas.fingerprint(contract), name] });
    Object.freeze(this);
  }
  subscribe(options?: RequestOptions): Promise<EventSubscription<T>> {
    const state = eventState(this);
    return sessionFor(this.world).observations.event(this.world, state.body, data => {
      if (data.length > Math.min(256 * 1024, Math.floor(state.codec.limits.maxBytes / 2))) throw new ValueError("event payload byte limit");
      const dynamic = state.codec.decode(state.payload, data);
      return (state.bindings ? state.bindings.fromValue(state.payload, dynamic, state.codec) : dynamic) as T;
    }, options);
  }
}
export class EventBinding<T> {
  readonly contract: string; readonly name: string; readonly fingerprint: string; #bindings: Bindings;
  constructor(bindings: Bindings, contract: string, fingerprint: string, name: string) {
    if (!(bindings instanceof Bindings) || bindings.schemas.fingerprint(contract) !== fingerprint) throw new ValueError("invalid generated event contract");
    payloadType(bindings.schemas, contract, name);
    this.#bindings = bindings; this.contract = contract; this.fingerprint = fingerprint; this.name = name; Object.freeze(this);
  }
  sourceFor(context: CallContext): EventSource<T> { return this.source(context.world, context.concrete, context.entity); }
  source(world: World, concrete: string, entity?: Entity): EventSource<T> {
    this.#bindings.verifyContract(this.contract, world.codec);
    const source = new EventSource<T>(world.callable(concrete, entity), this.name, this.contract);
    eventState(source).bindings = this.#bindings; return source;
  }
}
