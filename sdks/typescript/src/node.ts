/** Native implementation ownership. This entry point requires the Node runtime. */
import { versions } from "node:process";
import { textBytes } from "./cbor.js";
import type { Wire } from "./cbor.js";
import type { RequestOptions, World } from "./client.js";
import { BusyError, CancelledError, ProtocolError, RemoteError, ValueError } from "./errors.js";
import { functionSignature, methods, signature } from "./invocation.js";
import type { CallContext, Handler } from "./invocation.js";
import { array, bytes, check, uint } from "./protocol.js";
import { sessionFor } from "./session-control.js";
import type { ExecutionDriver, SessionControl } from "./session-control.js";
import { Entity } from "./values.js";
import { lifecycleResult, PluginState } from "./world-state.js";
import type { LifecycleStatus } from "./world-state.js";
import { ExecutableContract } from "./executable-bindings.js";
import { eventBytes, eventState } from "./events.js";
import type { EventSource } from "./events.js";
export async function publish<T>(source: EventSource<T>, payload: NoInfer<T>, options?: RequestOptions): Promise<void> {
  const state = eventState(source), data = eventBytes(source, payload);
  await sessionFor(state.world).request(state.world.scope.world, 27, [state.body, data], options, body => { array(body, 0); });
}
if (!versions.node) throw new ValueError("native execution requires Node");
interface Entry { world: World; concrete: string; handler: Handler; active: boolean; status: LifecycleStatus | undefined; }
const KEY = Symbol("registration"), drivers = new WeakMap<SessionControl, NativeExecution>();
export class Registration {
  #entry: Entry; #session: SessionControl; #unregistering: Promise<void> | undefined;
  constructor(key: typeof KEY, entry: Entry, session: SessionControl) {
    if (key !== KEY) throw new ValueError("registrations come from register"); this.#entry = entry; this.#session = session; Object.freeze(this);
  }
  get active(): boolean { return this.#entry.active && !this.#session.closed; }
  get status(): LifecycleStatus | undefined { return this.#entry.status; }
  async unregister(options: RequestOptions = {}): Promise<void> {
    if (this.#unregistering) return await this.#unregistering;
    if (!this.active) return;
    this.#unregistering = this.#unregister(options); return await this.#unregistering;
  }
  async #unregister(options: RequestOptions): Promise<void> {
    try {
      await this.#session.request(this.#entry.world.scope.world, 15, [this.#entry.concrete], options, body => {
        this.#entry.status = lifecycleResult(this.#entry.world.scope, body); this.#entry.active = false;
      }, true);
    } catch (error) { this.#session.close(); throw error; }
  }
}
class NativeExecution implements ExecutionDriver {
  #session: SessionControl; #entries = new Map<string, Entry>();
  #incoming = new Map<bigint, { world: bigint; abort: AbortController }>(); #last = 0n;
  constructor(session: SessionControl) { this.#session = session; session.setExecution(this); }
  async register(world: World, concrete: string, handler: Handler, options: RequestOptions): Promise<Registration> {
    const kind = world.schemas.declaration(concrete).kind;
    if (!["behaviour", "service", "system"].includes(kind) || typeof handler !== "function") throw new ValueError("expected a concrete executable and handler");
    // This ordinary slice cannot own partially supported stream contracts.
    for (const method of methods(world.schemas, concrete).values()) functionSignature(world.schemas, method);
    const key = `${world.scope.world}/${concrete}`;
    if (this.#entries.has(key)) throw new ValueError("immutable handler replacement requires a fresh session");
    if (this.#entries.size >= 64) throw new BusyError("registration limit");
    const entry: Entry = { world, concrete, handler, active: false, status: undefined }; this.#entries.set(key, entry);
    const registration = new Registration(KEY, entry, this.#session);
    try {
      await this.#session.request(world.scope.world, 34, [concrete, world.schemas.fingerprint(concrete)], options, body => {
        entry.status = lifecycleResult(world.scope, body); entry.active = true;
      }, true);
      return registration;
    } catch (error) {
      if (error instanceof RemoteError || error instanceof BusyError || error instanceof ValueError) this.#entries.delete(key);
      else this.#session.close();
      throw error;
    }
  }
  dispatch(id: bigint, world: bigint, body: Wire): void {
    check(this.#session.capabilities.includes(3) && id > this.#last); this.#last = id;
    check(this.#incoming.size < 32, "incoming dispatch limit");
    const fields = array(body, 7), target = uint(fields[0], 1n), selected = array(fields[1]);
    check(selected.length === (target === 0n ? 1 : 0));
    check(typeof fields[2] === "string" && typeof fields[3] === "string" && typeof fields[4] === "string");
    const entry = this.#entries.get(`${world}/${fields[2]}`); check(entry, "dispatch has no immutable handler");
    const codec = entry.world.codec, expected = target === 0n ? "behaviour" : "service";
    check(codec.schemas.declaration(entry.concrete).kind === expected && codec.schemas.fingerprint(entry.concrete) === fields[3], "dispatch contract mismatch");
    const entity = selected.length ? new Entity(entry.world.scope, uint(selected[0], undefined, true)) : undefined;
    const deadlineMs = Number(uint(fields[6], 0xffffffffn, true)), payload = bytes(fields[5]), abort = new AbortController();
    const context: CallContext = Object.freeze({ world: entry.world, codec, entity, concrete: entry.concrete, signal: abort.signal, deadlineMs });
    this.#incoming.set(id, { world, abort });
    // Application work is detached from socket reading, including nested/self calls.
    void this.#run(id, entry, context, fields[4], payload);
  }
  async #run(id: bigint, entry: Entry, context: CallContext, method: string, payload: Uint8Array): Promise<void> {
    let kind: 1 | 2 = 1, body: Wire;
    try {
      const shape = signature(context.codec.schemas, context.concrete, method);
      const arguments_ = context.codec.decode(shape.parameters, payload) as unknown[];
      const value = await Promise.resolve().then(() => {
        if (context.signal.aborted) throw new ValueError("dispatch cancelled before execution");
        return entry.handler(context, method, arguments_);
      });
      body = [context.codec.encode(shape.result, value)];
    } catch { kind = 2; body = ["implementation_error", "implementation failed"]; }
    try { this.#session.respond(id, context.world.scope.world, kind, body); }
    catch (error) {
      // Local frame preparation can reject a finite result that fits its codec
      // budget but not the surrounding inline envelope. Fail that call safely.
      if (kind === 1 && error instanceof ProtocolError && !this.#session.closed) {
        try { this.#session.respond(id, context.world.scope.world, 2, ["implementation_error", "implementation result exceeds inline limits"]); }
        catch { this.#session.close(); }
      } else this.#session.close();
    }
    finally { this.#incoming.delete(id); }
  }
  cancel(world: bigint, body: Wire): void {
    const fields = array(body, 2), id = uint(fields[0], undefined, true); check(id <= this.#last && typeof fields[1] === "string");
    const call = this.#incoming.get(id);
    if (call) { check(call.world === world, "cancellation world mismatch"); if (!call.abort.signal.aborted) call.abort.abort(fields[1]); }
  }
  close(): void {
    for (const entry of this.#entries.values()) entry.active = false;
    for (const call of this.#incoming.values()) call.abort.abort("transport_disconnected"); this.#incoming.clear();
  }
}
export function register<I>(world: World, contract: ExecutableContract<I>, implementation: NoInfer<I>, options?: RequestOptions): Promise<Registration>;
export function register(world: World, concrete: string, handler: Handler, options?: RequestOptions): Promise<Registration>;
export async function register(world: World, target: string | ExecutableContract<unknown>, implementation: unknown, options: RequestOptions = {}): Promise<Registration> {
  if (options.signal instanceof AbortSignal && options.signal.aborted) throw new CancelledError("registration cancelled before send");
  if (typeof target !== "string" && !(target instanceof ExecutableContract)) throw new ValueError("expected a concrete ID or generated contract");
  if (target instanceof ExecutableContract) target.verify(world.codec);
  const concrete = typeof target === "string" ? target : target.typeId;
  const handler = typeof target === "string" ? implementation as Handler : target.bind(implementation);
  const session = sessionFor(world); let driver = drivers.get(session);
  if (!driver) { driver = new NativeExecution(session); drivers.set(session, driver); }
  return await driver.register(world, concrete, handler, options);
}
export async function reportLifecycle(world: World, request: LifecycleStatus, status: PluginState, message = "", options: RequestOptions = {}): Promise<void> {
  if (request?.scope !== world.scope || typeof request.generation !== "bigint" || request.generation < 0n || request.generation >= 1n << 64n
    || !Number.isInteger(status) || status < 0 || status > 2 || typeof message !== "string") throw new ValueError("invalid lifecycle report/context");
  let length: number;
  try { length = textBytes(message).length; } catch { throw new ValueError("invalid lifecycle report Unicode"); }
  if (length > 4096 || (status !== PluginState.Failed && message !== "")) throw new ValueError("invalid lifecycle report message");
  await sessionFor(world).request(world.scope.world, 17, [request.generation, BigInt(status), message], options, body => { array(body, 0); }, true);
}
export async function ready(world: World, options: RequestOptions = {}): Promise<void> {
  await reportLifecycle(world, await world.lifecycle(undefined, options), PluginState.Ready, "", options);
}
