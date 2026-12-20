/** Native implementation ownership. This entry point requires the Node runtime. */
import process from "node:process";
import { readFile } from "node:fs/promises";
import { textBytes } from "./cbor.js";
import type { Wire } from "./cbor.js";
import { Capability, Client } from "./client.js";
import type { ClientOptions, RequestOptions, World } from "./client.js";
import { BusyError, CancelledError, HttpError, ProtocolError, RemoteError, TimeoutError, ValueError } from "./errors.js";
import { functionSignature, methods, signature, transientSignature } from "./invocation.js";
import type { Awaitable, CallContext, Handler } from "./invocation.js";
import { array, bytes, check, uint } from "./protocol.js";
import { sessionFor } from "./session-control.js";
import type { ExecutionDriver, SessionControl } from "./session-control.js";
import { Entity } from "./values.js";
import { lifecycleResult, PluginState } from "./world-state.js";
import type { LifecycleStatus } from "./world-state.js";
import { ExecutableContract, PluginBinding } from "./executable-bindings.js";
import type { PluginImplementation } from "./executable-bindings.js";
import { eventBytes, eventState } from "./events.js";
import type { EventSource } from "./events.js";
import type { CalleeStreams, StreamScope } from "./streams.js";
export interface StreamCallContext extends CallContext { readonly streams: StreamScope | undefined; }
export type StreamHandler = (context: StreamCallContext, method: string, arguments_: readonly unknown[]) => Awaitable<unknown>;
export async function publish<T>(source: EventSource<T>, payload: NoInfer<T>, options?: RequestOptions): Promise<void> {
  const state = eventState(source), data = eventBytes(source, payload);
  await sessionFor(state.world).request(state.world.scope.world, 27, [state.body, data], options, body => { array(body, 0); });
}
if (!process.versions.node) throw new ValueError("native execution requires Node");
interface Entry { world: World; concrete: string; handler: Handler; streaming: boolean; active: boolean; status: LifecycleStatus | undefined; }
interface Incoming { preparing: boolean; world: bigint; abort: AbortController; streaming: boolean; finished: boolean; terminal: boolean; acknowledged: boolean; }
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
  #incoming = new Map<bigint, Incoming>(); #retired = new Map<bigint, { world: bigint; acknowledged: boolean }>(); #last = 0n;
  constructor(session: SessionControl) { this.#session = session; session.setExecution(this); }
  async register(world: World, concrete: string, handler: Handler, options: RequestOptions, streaming = false): Promise<Registration> {
    const kind = world.schemas.declaration(concrete).kind;
    if (!["behaviour", "service", "system"].includes(kind) || typeof handler !== "function") throw new ValueError("expected a concrete executable and handler");
    for (const method of methods(world.schemas, concrete).values()) {
      if (streaming) transientSignature(world.schemas, method); else functionSignature(world.schemas, method);
    }
    const key = `${world.scope.world}/${concrete}`;
    if (this.#entries.has(key)) throw new ValueError("immutable handler replacement requires a fresh session");
    if (this.#entries.size >= 64) throw new BusyError("registration limit");
    const entry: Entry = { world, concrete, handler, streaming, active: false, status: undefined };
    if (streaming) this.#session.streams.enableCallee(world); this.#entries.set(key, entry);
    const registration = new Registration(KEY, entry, this.#session);
    try {
      await this.#session.request(world.scope.world, 34, [concrete, world.schemas.fingerprint(concrete)], options, body => {
        entry.status = lifecycleResult(world.scope, body); entry.active = true;
      }, true);
      return registration;
    } catch (error) {
      if (error instanceof RemoteError || error instanceof BusyError || error instanceof ValueError) {
        this.#entries.delete(key);
        if (![...this.#entries.values()].some(entry => entry.streaming && entry.world === world)) this.#session.streams.disableCallee(world);
      } else this.#session.close();
      throw error;
    }
  }
  reserve(id: bigint, world: bigint): AbortSignal {
    check(this.#session.capabilities.includes(3) && id > this.#last); this.#last = id;
    check(this.#incoming.size < 32, "incoming dispatch limit");
    const incoming: Incoming = { preparing: true, world, abort: new AbortController(), streaming: false, finished: false, terminal: false, acknowledged: false };
    this.#incoming.set(id, incoming); return incoming.abort.signal;
  }
  discard(id: bigint, world: bigint): void {
    const incoming = this.#incoming.get(id); check(incoming && incoming.preparing && incoming.world === world);
    this.#incoming.delete(id);
  }
  dispatch(id: bigint, world: bigint, body: Wire, reserved = false): void {
    if (!reserved) this.reserve(id, world);
    const incoming = this.#incoming.get(id); check(incoming && incoming.preparing && incoming.world === world);
    incoming.preparing = false;
    const fields = array(body, 7), target = uint(fields[0], 1n), selected = array(fields[1]);
    check(selected.length === (target === 0n ? 1 : 0));
    check(typeof fields[2] === "string" && typeof fields[3] === "string" && typeof fields[4] === "string");
    const entry = this.#entries.get(`${world}/${fields[2]}`); check(entry, "dispatch has no immutable handler");
    let codec = this.#session.callCodec(entry.world.codec); const expected = target === 0n ? "behaviour" : "service";
    check(codec.schemas.declaration(entry.concrete).kind === expected && codec.schemas.fingerprint(entry.concrete) === fields[3], "dispatch contract mismatch");
    const entity = selected.length ? new Entity(entry.world.scope, uint(selected[0], undefined, true)) : undefined;
    const deadlineMs = Number(uint(fields[6], 0xffffffffn, true)), payload = bytes(fields[5]), abort = incoming.abort;
    let bridge: CalleeStreams | undefined;
    if (entry.streaming) {
      const member = methods(codec.schemas, entry.concrete).get(fields[4]); check(member, "unknown streaming dispatch method");
      const shape = transientSignature(codec.schemas, member);
      if (shape.streaming) {
        incoming.streaming = true;
        bridge = this.#session.streams.attachCallee(world, id, shape.parameters, payload, (reason, authoritative) => {
          if (reason !== "completed" && !abort.signal.aborted) abort.abort(reason);
          if (authoritative) { incoming.terminal = true; if (incoming.finished) this.#retire(id, incoming); }
        });
        codec = bridge.codec;
      } else check(!this.#session.streams.hasCallee(world, id), "ordinary method received a stream scope");
    } else check(!this.#session.streams.hasCallee(world, id), "ordinary registration received a stream scope");
    const context: CallContext = Object.freeze({ world: entry.world, codec, entity, concrete: entry.concrete, signal: abort.signal, deadlineMs,
      ...(entry.streaming ? { streams: bridge?.scope } : {}) });
    // Application work is detached from socket reading, including nested/self calls.
    void this.#run(id, entry, context, fields[4], payload, incoming, bridge);
  }
  #retire(id: bigint, incoming: Incoming): void {
    this.#incoming.delete(id);
    if (incoming.streaming && !this.#session.closed) {
      if (this.#retired.size >= 64) this.#retired.delete(this.#retired.keys().next().value!);
      this.#retired.set(id, { world: incoming.world, acknowledged: incoming.acknowledged });
    }
  }
  async #run(id: bigint, entry: Entry, context: CallContext, method: string, payload: Uint8Array, incoming: Incoming, bridge?: CalleeStreams): Promise<void> {
    let kind: 1 | 2 = 1, body: Wire;
    try {
      const member = methods(context.codec.schemas, context.concrete).get(method); check(member);
      const shape = entry.streaming ? transientSignature(context.codec.schemas, member) : signature(context.codec.schemas, context.concrete, method);
      const arguments_ = bridge ? bridge.arguments : context.codec.decode(shape.parameters, payload) as unknown[];
      const value = await Promise.resolve().then(() => {
        if (context.signal.aborted) throw new ValueError("dispatch cancelled before execution");
        return entry.handler(context, method, arguments_);
      });
      body = [bridge ? bridge.encode(shape.result, value) : context.codec.encode(shape.result, value)];
    } catch { kind = 2; body = ["implementation_error", "implementation failed"]; }
    if (incoming.streaming && context.signal.aborted) { kind = 2; body = ["cancelled", "stream invocation cancelled"]; incoming.acknowledged = true; }
    bridge?.replied();
    try { await this.#session.respond(id, context.world.scope.world, kind, body, kind === 1 ? { signal: context.signal } : {}); }
    catch (error) {
      // A result may fit its schema budget but fail finite transfer preparation.
      // Report a bounded failure without replaying application work.
      if (kind === 1 && (error instanceof ProtocolError || error instanceof HttpError || error instanceof BusyError
        || error instanceof CancelledError || error instanceof TimeoutError) && !this.#session.closed) {
        try { await this.#session.respond(id, context.world.scope.world, 2, ["implementation_error", "implementation result transfer failed"]); }
        catch { this.#session.close(); }
      } else this.#session.close();
    }
    finally { incoming.finished = true; if (!incoming.streaming || incoming.terminal) this.#retire(id, incoming); }
  }
  cancel(world: bigint, body: Wire): void {
    const fields = array(body, 2), id = uint(fields[0], undefined, true); check(id <= this.#last && typeof fields[1] === "string");
    const call = this.#incoming.get(id);
    const retired = this.#retired.get(id);
    if (call) {
      check(call.world === world, "cancellation world mismatch"); if (!call.abort.signal.aborted) call.abort.abort(fields[1]);
      if (call.streaming && call.finished && !call.acknowledged) {
        call.acknowledged = true; void this.#session.respond(id, world, 2, ["cancelled", "stream invocation cancelled"]).catch(() => this.#session.close());
      }
    } else if (retired) {
      check(retired.world === world, "retired stream cancellation world mismatch");
      if (!retired.acknowledged) { retired.acknowledged = true; void this.#session.respond(id, world, 2, ["cancelled", "stream invocation cancelled"]).catch(() => this.#session.close()); }
    }
  }
  close(): void {
    for (const entry of this.#entries.values()) entry.active = false;
    for (const call of this.#incoming.values()) call.abort.abort("transport_disconnected"); this.#incoming.clear(); this.#retired.clear();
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
export function registerStreaming<I>(world: World, contract: ExecutableContract<I>, implementation: NoInfer<I>, options?: RequestOptions): Promise<Registration>;
export function registerStreaming(world: World, concrete: string, handler: StreamHandler, options?: RequestOptions): Promise<Registration>;
export async function registerStreaming(world: World, target: string | ExecutableContract<unknown>, implementation: unknown, options: RequestOptions = {}): Promise<Registration> {
  if (options.signal instanceof AbortSignal && options.signal.aborted) throw new CancelledError("registration cancelled before send");
  if (typeof target !== "string" && !(target instanceof ExecutableContract)) throw new ValueError("expected a concrete ID or generated contract");
  if (target instanceof ExecutableContract) target.verify(world.codec);
  const concrete = typeof target === "string" ? target : target.typeId;
  const handler = typeof target === "string" ? implementation as StreamHandler : target.bindStreaming(implementation);
  if (typeof handler !== "function") throw new ValueError("expected a stream handler");
  const session = sessionFor(world); let driver = drivers.get(session);
  if (!driver) { driver = new NativeExecution(session); drivers.set(session, driver); }
  return await driver.register(world, concrete, (context, method, arguments_) => handler(context as StreamCallContext, method, arguments_), options, true);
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

export interface PluginConfig {
  readonly url: string;
  readonly credential: string;
  readonly world: bigint;
  readonly clientOptions?: ClientOptions;
}

async function credentialFromEnv(): Promise<string> {
  if (process.env.FRAMEWORK_CREDENTIAL !== undefined) return process.env.FRAMEWORK_CREDENTIAL;
  if (process.env.FRAMEWORK_CREDENTIAL_FILE !== undefined) return (await readFile(process.env.FRAMEWORK_CREDENTIAL_FILE, "utf8")).trim();
  throw new ValueError("FRAMEWORK_CREDENTIAL or FRAMEWORK_CREDENTIAL_FILE is required");
}

/** Native startup session with implicit registration for attached implementations. */
export class PluginClient {
  #entries = new Map<string, { world: World; handlers: Map<bigint | undefined, { implementation: PluginImplementation | PluginBinding; binding: PluginBinding }>; registration: Registration }>();
  #worlds = new Map<bigint, World>();
  #pending: Promise<void> = Promise.resolve();
  #running = false;
  private constructor(readonly client: Client) {}
  static async connect(url: string, credential: string, options: ClientOptions = {}): Promise<PluginClient> {
    return new PluginClient(await Client.connect(url, credential, { ...options, capabilities: options.capabilities ?? [Capability.Read, Capability.Write, Capability.InstallSchema, Capability.Execute] }));
  }
  static async fromEnv(): Promise<PluginClient> {
    const credential = await credentialFromEnv();
    return await PluginClient.connect(process.env.FRAMEWORK_URL ?? "http://127.0.0.1:7760/v2/sessions", credential);
  }
  async world(id: bigint = BigInt(process.env.FRAMEWORK_WORLD ?? "1")): Promise<PluginWorld> {
    const world = await this.client.world(id); this.#worlds.set(id, world);
    return new PluginWorld(this, world);
  }
  close(): void { this.client.close(); }
  attach(world: World, kind: "behaviour" | "service" | "system", implementation: PluginImplementation | PluginBinding, entity?: Entity): Promise<void> {
    if (this.#running) return Promise.reject(new ValueError("attach implementations before running the plugin"));
    if (this.#worlds.get(world.scope.world) !== world || (entity !== undefined && entity.scope !== world.scope))
      return Promise.reject(new ValueError("implementation belongs to a different world/session"));
    const operation = this.#pending.then(async () => {
      const binding = implementation instanceof PluginBinding ? implementation : implementation.frameworkBinding();
      binding.verify(world.codec);
      if (world.schemas.declaration(binding.typeId).kind !== kind || (kind === "behaviour") !== (entity !== undefined)) throw new ValueError("implementation kind mismatch");
      const key = `${world.scope.world}/${binding.typeId}`, identity = entity?.id;
      const previous = this.#entries.get(key), handlers = previous?.handlers ?? new Map();
      if (handlers.has(identity)) {
        if (handlers.get(identity)!.implementation === implementation) return;
        throw new ValueError("implementation already attached to this entity or singleton");
      }
      if (entity) await world.attachBehaviour(entity, binding.typeId);
      else if (kind === "service") await world.declareService(binding.typeId);
      else await world.declareSystem(binding.typeId);
      handlers.set(identity, { implementation, binding });
      if (!previous) {
        const session = sessionFor(world); let driver = drivers.get(session);
        if (!driver) { driver = new NativeExecution(session); drivers.set(session, driver); }
        const registration = await driver.register(world, binding.typeId, (context, method, args) => {
          const target = handlers.get(context.entity?.id);
          if (!target) throw new ValueError("no local implementation for this entity");
          return target.binding.handler(context, method, args);
        }, {}, binding.streaming);
        this.#entries.set(key, { world, handlers, registration });
      }
    });
    this.#pending = operation.catch(() => {});
    return operation;
  }
  async run(signal?: AbortSignal): Promise<void> {
    if (this.#running) throw new ValueError("plugin session already running");
    this.#running = true;
    await this.#pending;
    if (!this.#entries.size) { this.close(); throw new ValueError("expected attached implementations before running"); }
    const controller = new AbortController(), stop = (): void => controller.abort();
    process.once("SIGINT", stop); process.once("SIGTERM", stop);
    signal?.addEventListener("abort", stop, { once: true }); if (signal?.aborted) stop();
    const worlds = new Map([...this.#entries.values()].map(entry => [entry.world.scope.world, entry.world]));
    try {
      await Promise.all([...worlds.values()].map(async world => {
        const observation = world.observeLifecycle(), abort = (): void => { void observation.close().catch(() => {}); };
        controller.signal.addEventListener("abort", abort, { once: true });
        try {
          const report = async (request?: LifecycleStatus): Promise<void> => {
            try { if (request) await reportLifecycle(world, request, PluginState.Ready); else await ready(world); }
            catch (error) { if (!(error instanceof RemoteError && error.code === "stale_lifecycle")) throw error; }
          };
          if (controller.signal.aborted) return;
          await report();
          for await (const request of observation) { if (controller.signal.aborted) break; await report(request); }
        } finally { controller.signal.removeEventListener("abort", abort); await observation.close(); }
      }));
    } finally {
      stop(); process.removeListener("SIGINT", stop); process.removeListener("SIGTERM", stop); signal?.removeEventListener("abort", stop);
      try { if (!this.client.closed) for (const entry of [...this.#entries.values()].reverse()) await entry.registration.unregister(); }
      finally { this.close(); }
    }
  }
}

export class PluginWorld {
  constructor(readonly plugin: PluginClient, readonly world: World) {}
  ensureSchema(sources: readonly (readonly [string, string, string])[]): Promise<void> { return this.world.ensureSchema(sources); }
  async getOrCreateEntity(key: string, existing?: Entity): Promise<PluginEntity> {
    return new PluginEntity(this, await this.world.getOrCreateEntity(key, existing));
  }
  entity(entity: Entity): PluginEntity { return new PluginEntity(this, entity); }
  attachService(implementation: PluginImplementation | PluginBinding): Promise<void> { return this.plugin.attach(this.world, "service", implementation); }
  attachSystem(implementation: PluginImplementation | PluginBinding): Promise<void> { return this.plugin.attach(this.world, "system", implementation); }
}

export class PluginEntity {
  constructor(readonly world: PluginWorld, readonly entity: Entity) {}
  get id(): bigint { return this.entity.id; }
  attachBehaviour(implementation: PluginImplementation | PluginBinding): Promise<void> {
    return this.world.plugin.attach(this.world.world, "behaviour", implementation, this.entity);
  }
}

/** Run bound handlers in one native session, with cooperative lifecycle readiness. */
export async function servePlugin(config: PluginConfig, bindings: readonly PluginBinding[], signal?: AbortSignal): Promise<void> {
  if (!bindings.length || new Set(bindings.map(binding => binding.typeId)).size !== bindings.length
    || bindings.some(binding => !(binding instanceof PluginBinding))) throw new ValueError("expected distinct plugin implementations");
  const capabilities = config.clientOptions?.capabilities ?? [Capability.Read, Capability.Execute];
  if (!capabilities.includes(Capability.Read) || !capabilities.includes(Capability.Execute)) throw new ValueError("plugin runner requires Read and Execute");
  if (signal?.aborted) return;
  const client = await Client.connect(config.url, config.credential, { ...config.clientOptions, capabilities });
  const registrations: Registration[] = [];
  try {
    const world = await client.world(config.world), observation = world.observeLifecycle();
    const abort = (): void => { void observation.close().catch(() => {}); };
    signal?.addEventListener("abort", abort, { once: true });
    try {
      for (const binding of bindings) {
        if (signal?.aborted) return;
        binding.verify(world.codec);
        const session = sessionFor(world); let driver = drivers.get(session);
        if (!driver) { driver = new NativeExecution(session); drivers.set(session, driver); }
        registrations.push(await driver.register(world, binding.typeId, binding.handler, {}, binding.streaming));
      }
      const report = async (state?: LifecycleStatus): Promise<void> => {
        try { if (state) await reportLifecycle(world, state, PluginState.Ready); else await ready(world); }
        catch (error) { if (!(error instanceof RemoteError && error.code === "stale_lifecycle")) throw error; }
      };
      if (signal?.aborted) return;
      await report();
      for await (const state of observation) { if (signal?.aborted) break; await report(state); }
    } finally { signal?.removeEventListener("abort", abort); await observation.close(); }
  } finally {
    try { if (!client.closed) for (const registration of registrations.reverse()) await registration.unregister(); }
    finally { client.close(); }
  }
}

/** Default CLI entry point. Configuration is read from the process environment. */
export async function runPlugin(...bindings: readonly PluginBinding[]): Promise<void> {
  const credential = await credentialFromEnv();
  const controller = new AbortController(), stop = (): void => controller.abort();
  process.once("SIGINT", stop); process.once("SIGTERM", stop);
  try {
    await servePlugin({ url: process.env.FRAMEWORK_URL ?? "http://127.0.0.1:7760/v2/sessions", credential,
      world: BigInt(process.env.FRAMEWORK_WORLD ?? "1") }, bindings, controller.signal);
  } finally { process.removeListener("SIGINT", stop); process.removeListener("SIGTERM", stop); }
}
