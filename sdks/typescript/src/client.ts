/** Authenticated NATS sessions shared by native Node and browsers. */
import { decode, encode, limits } from "./cbor.js";
import type { Limits, Wire } from "./cbor.js";
import { BusyError, CancelledError, ClosedError, ProtocolError, RemoteError, TimeoutError, ValueError } from "./errors.js";
import { Schemas } from "./schema.js";
import { Entity, Scope, ValueCodec } from "./values.js";
import { array, bytes, check, MAX_ID, uint } from "./protocol.js";
import { queryPlan, queryResult, relationshipResult } from "./queries.js";
import type { Projection, Query, QueryResult, Relationship } from "./queries.js";
import { browsePlan, browseResult } from "./browse.js";
import type { BrowseRequest, BrowsePage } from "./browse.js";
import { componentType } from "./bindings.js";
import type { ComponentBinding, ComponentType } from "./bindings.js";
import { instanceResult, LifecycleAction, lifecycleFields, lifecycleResult } from "./world-state.js";
import type { Instances, LifecycleStatus } from "./world-state.js";
import { installBody, installedPackages, reflectionRows, requireExtension, sourceResult } from "./schema-control.js";
import type { SchemaSource } from "./schema-control.js";
import { attachSession, sessionFor } from "./session-control.js";
import type { ExecutionDriver, ReplyValidator, SessionControl } from "./session-control.js";
import { Callable } from "./invocation.js";
import { Observations } from "./subscriptions.js";
import type { BrowseSubscription, InstanceSubscription, LifecycleObservation, QuerySubscription } from "./subscriptions.js";
import { Blobs } from "./blobs.js";
import { Streams } from "./streams.js";
import { BULK, HTTP_PROFILE, Transfers } from "./transfers.js";
import { NatsSocket } from "./nats.js";

export const Capability = Object.freeze({ Read: 0, Write: 1, InstallSchema: 2, Execute: 3, Lifecycle: 4, Invoke: 5 } as const);
export type Capability = typeof Capability[keyof typeof Capability];
export interface RequestOptions { readonly timeoutMs?: number; readonly signal?: AbortSignal; }
export interface InvokeOptions extends RequestOptions { readonly deadlineMs?: number; }
export interface ClientOptions extends RequestOptions {
  readonly capabilities?: readonly Capability[];
  readonly maxPending?: number;
  readonly httpTransfers?: boolean;
  readonly maxBulkBytes?: number;
  readonly maxTransfers?: number;
  readonly maxBlobBytes?: bigint;
  readonly limits?: Partial<Limits>;
}
interface Pending {
  world: bigint | null; operation: number;
  resolve: (value: Wire) => void; reject: (error: Error) => void; cleanup: () => void; validate: ReplyValidator;
  download: AbortController | undefined; received: boolean; abandoned: Error | undefined; deadline: number;
  abandon: (error: Error) => void;
  control: boolean | "stream";
}
const PROFILE = "framework-value-cbor-v1", KEY = Symbol("session value");
function timeout(value: number | undefined, fallback = 10000): number {
  const result = value ?? fallback;
  if (!Number.isSafeInteger(result) || result < 1 || result > 0x7fffffff) throw new ValueError("invalid request timeout");
  return result;
}
function signal(value: AbortSignal | undefined): void {
  if (value !== undefined && !(value instanceof AbortSignal)) throw new ValueError("invalid abort signal");
  if (value?.aborted) throw new CancelledError("request cancelled");
}
function transferOptions(options: ClientOptions): void {
  if ((options.maxBlobBytes !== undefined && (typeof options.maxBlobBytes !== "bigint" || options.maxBlobBytes < 0n || options.maxBlobBytes > MAX_ID))
    || (options.httpTransfers !== undefined && typeof options.httpTransfers !== "boolean")
    || !Number.isSafeInteger(options.maxBulkBytes ?? 64 * 1024 * 1024) || (options.maxBulkBytes ?? 64 * 1024 * 1024) < (options.limits?.maxBytes ?? 1024 * 1024)
    || (options.maxBulkBytes ?? 64 * 1024 * 1024) > 2 ** 31
    || !Number.isSafeInteger(options.maxTransfers ?? 8) || (options.maxTransfers ?? 8) < 1 || (options.maxTransfers ?? 8) > 256)
    throw new ValueError("invalid HTTP transfer bounds");
}
function validateReply(operation: number, body: Wire): void {
  // Validate even abandoned requests before releasing their admission slot.
  if (operation === 0) { array(body, 6); return; }
  if (operation === 2) {
    for (const row of array(body)) {
      const fields = array(row, 3); check(typeof fields[0] === "string" && typeof fields[1] === "string"); bytes(fields[2]);
    }
  } else if (operation === 4 || operation === 35) uint(body, MAX_ID, true);
  else if (operation === 3 || operation === 5 || operation === 7 || operation === 10 || operation === 12 || operation === 36) array(body, 0);
  else if (operation === 6) {
    const fields = array(body, 2), value = array(fields[0]); check(value.length <= 1);
    if (value.length) bytes(value[0]); check(bytes(fields[1]).length > 0);
  } else if (operation === 8 || operation === 11 || operation === 13) check(typeof body === "boolean");
  else check(false, "unexpected reply operation");
}

/** A fresh session owns its reference scopes. Closing never reconnects or replays work. */
export class Client {
  #socket: WebSocket | NatsSocket; #limits: Limits; #maxPending: number; #timeout: number;
  #pending = new Map<bigint, Pending>(); #next = 1n; #closed = false; #ready = false;
  #caps: readonly Capability[] = []; #handles: readonly bigint[] = [];
  #worlds = new Map<bigint, World>();
  #execution: ExecutionDriver | undefined; #controls = 0; #session: SessionControl;
  #observations: Observations;
  #streams: Streams; #streamRequests = 0; #http: Transfers | undefined; #callLimits: Limits;
  private constructor(socket: WebSocket | NatsSocket, options: ClientOptions) {
    this.#socket = socket; this.#limits = limits(options.limits); this.#timeout = timeout(options.timeoutMs);
    this.#maxPending = options.maxPending ?? 32; this.#callLimits = this.#limits;
    const owner = this;
    this.#session = {
      get observations() { return owner.#observations; },
      get streams() { return owner.#streams; },
      maxBlobBytes: options.maxBlobBytes ?? 16n * 1024n ** 3n,
      blobHttp: () => { if (this.#closed) throw new ClosedError("client closed"); if (!this.#http) throw new ValueError("blob access requires negotiated HTTP support"); return this.#http; },
      callCodec: codec => new ValueCodec(codec.schemas, codec.scope, this.#callLimits),
      get closed() { return owner.#closed; }, get capabilities() { return owner.#caps; },
      close: () => this.close(), setExecution: driver => { if (this.#execution) throw new ValueError("execution driver already installed"); this.#execution = driver; },
      request: (world, operation, body, requestOptions, validate, control, abandon, sent) => this.#request(world, operation, body, requestOptions, validate, control, abandon, sent),
      respond: (id, world, kind, body, requestOptions) => this.#respond(id, world, kind, body, requestOptions),
    };
    this.#observations = new Observations(this.#session);
    this.#streams = new Streams(this.#session);
    if (!Number.isSafeInteger(this.#maxPending) || this.#maxPending < 1 || this.#maxPending > 65535)
      throw new ValueError("invalid pending request limit");
    socket.binaryType = "arraybuffer";
    socket.addEventListener("message", event => {
      try { this.#receive((event as MessageEvent).data); }
      catch (error) { this.#fail(error instanceof ProtocolError ? error : new ProtocolError("invalid server message")); }
    });
    socket.addEventListener("close", () => this.#fail(new ClosedError("connection closed")));
    socket.addEventListener("error", event => this.#fail((event as CustomEvent).detail instanceof RemoteError ? (event as CustomEvent<RemoteError>).detail : new ClosedError("connection failed")));
  }
  static async connect(url: string, token: string, options: ClientOptions = {}): Promise<Client> {
    // Validate before allocating a socket or retaining the credential in a request.
    let address: URL;
    try { address = new URL(url); } catch { throw new ValueError("invalid runtime session URL"); }
    if (!["ws:", "wss:", "http:", "https:"].includes(address.protocol) || address.username || address.password || address.hash
      || (["http:", "https:"].includes(address.protocol) && (address.pathname !== "/v2/sessions" || address.search)))
      throw new ValueError("invalid runtime session URL");
    if (typeof token !== "string" || !/^[\x21-\x7e]{32,512}$/.test(token)) throw new ValueError("invalid credential");
    const caps = [...(options.capabilities ?? [Capability.Read, Capability.Write])];
    if (caps.length > 6 || new Set(caps).size !== caps.length || caps.some(c => !Number.isInteger(c) || c < 0 || c > 5))
      throw new ValueError("invalid capabilities");
    limits(options.limits); timeout(options.timeoutMs); signal(options.signal); transferOptions(options);
    if (!Number.isSafeInteger(options.maxPending ?? 32) || (options.maxPending ?? 32) < 1 || (options.maxPending ?? 32) > 65535)
      throw new ValueError("invalid pending request limit");
    let socket: WebSocket | NatsSocket;
    try { socket = address.protocol.startsWith("http") ? new NatsSocket(address.href, limits(options.limits).maxBytes, timeout(options.timeoutMs)) : new WebSocket(address.href); } catch { throw new ClosedError("could not create transport"); }
    const client = new Client(socket, options);
    try {
      await new Promise<void>((resolve, reject) => {
        const done = (error?: Error): void => {
          clearTimeout(timer); socket.removeEventListener("open", open); socket.removeEventListener("close", closed);
          socket.removeEventListener("error", closed); options.signal?.removeEventListener("abort", cancelled);
          if (error) reject(error); else resolve();
        };
        const open = (): void => done(), closed = (): void => done(new ClosedError("connection failed"));
        const cancelled = (): void => done(new CancelledError("connection cancelled"));
        const timer = setTimeout(() => done(new TimeoutError("connection timed out")), client.#timeout);
        socket.addEventListener("open", open); socket.addEventListener("close", closed); socket.addEventListener("error", closed);
        options.signal?.addEventListener("abort", cancelled, { once: true });
      });
      const hello = array(await client.#request(null, 0, [token, [1n], options.httpTransfers === false ? [PROFILE] : [PROFILE, HTTP_PROFILE], new Uint8Array(caps)], options), 6);
      check(bytes(hello[0]).length === 24);
      const granted = [...bytes(hello[1])]; check(new Set(granted).size === granted.length && granted.every(c => caps.includes(c as Capability)));
      const handles = array(hello[2]).map(v => uint(v, MAX_ID, true)); check(new Set(handles).size === handles.length);
      const maxBytes = Number(uint(hello[3], 0xffffffffn, true)), pending = Number(uint(hello[4], 65535n, true));
      check(hello[5] === PROFILE || (options.httpTransfers !== false && hello[5] === HTTP_PROFILE));
      client.#caps = Object.freeze(granted as Capability[]); client.#handles = Object.freeze(handles);
      client.#limits = limits({ ...client.#limits, maxBytes: Math.min(client.#limits.maxBytes, maxBytes) });
      client.#maxPending = Math.min(client.#maxPending, pending);
      if (hello[5] === HTTP_PROFILE) {
        client.#callLimits = limits({ ...client.#limits, maxBytes: options.maxBulkBytes ?? 64 * 1024 * 1024 });
        client.#http = new Transfers(address.href, bytes(hello[0]), client.#timeout, client.#callLimits.maxBytes, options.maxTransfers ?? 8);
      } else client.#callLimits = client.#limits;
      client.#ready = true;
      return client;
    } catch (error) { client.#fail(error instanceof Error ? error : new ProtocolError("handshake failed")); throw error; }
  }
  get capabilities(): readonly Capability[] { return this.#caps; }
  get worldHandles(): readonly bigint[] { return this.#handles; }
  get closed(): boolean { return this.#closed; }
  close(): void { this.#fail(new ClosedError("client closed")); }
  async world(handle: bigint, options: RequestOptions = {}): Promise<World> {
    signal(options.signal); timeout(options.timeoutMs, this.#timeout);
    if (this.#closed) throw new ClosedError("client closed");
    if (!this.#ready || !this.#handles.includes(handle)) throw new ValueError("world is not authorized by this session");
    // Cache completed views only: each caller retains its own deadline/cancellation.
    const cached = this.#worlds.get(handle); if (cached) return cached;
    let schemas: Schemas | undefined;
    await this.#request(handle, 2, [], options, async (body, active) => {
      schemas = await Schemas.fromRows(reflectionRows(body), this.#limits); active();
    });
    check(schemas); signal(options.signal);
    if (this.#closed) throw new ClosedError("client closed");
    // Concurrent loads must share one identity scope, even if both requested reflection.
    const existing = this.#worlds.get(handle); if (existing) return existing;
    const world = new World(KEY, new ValueCodec(schemas, new Scope(handle), this.#limits),
      (operation, body, requestOptions, validate) => this.#request(handle, operation, body, requestOptions, validate));
    attachSession(world, this.#session);
    this.#worlds.set(handle, world); return world;
  }
  #fail(error: Error): void {
    if (this.#closed) return; this.#closed = true;
    this.#http?.close();
    this.#execution?.close();
    this.#observations.close(error);
    this.#streams.close();
    for (const pending of this.#pending.values()) { pending.download?.abort(error); pending.cleanup(); pending.reject(error); }
    this.#pending.clear(); this.#worlds.clear(); this.#controls = 0; this.#streamRequests = 0;
    try { this.#socket.close(); } catch { /* A connecting/failed socket may already be closing. */ }
  }
  #send(envelope: Wire): void {
    if (this.#closed || this.#socket.readyState !== WebSocket.OPEN) throw new ClosedError("connection closed");
    const frame = encode(envelope, this.#limits);
    if (this.#socket.bufferedAmount > this.#limits.maxBytes - frame.length) throw new BusyError("outgoing socket byte limit");
    this.#socket.send(new Uint8Array(frame).buffer);
  }
  async #request(world: bigint | null, operation: number, body: Wire, options: RequestOptions = {},
    validate: ReplyValidator = body => validateReply(operation, body), control: boolean | "stream" = false,
    onAbandon?: (id: bigint) => void, onSent?: (id: bigint) => void): Promise<Wire> {
    const duration = timeout(options.timeoutMs, this.#timeout); signal(options.signal);
    if (this.#closed || this.#socket.readyState !== WebSocket.OPEN) throw new ClosedError("connection closed");
    const encoded = encode(body, operation === 20 && this.#http ? this.#callLimits : this.#limits);
    if (this.#http && operation === 20 && world !== null && encoded.length > Math.floor(this.#limits.maxBytes / 2)) {
      const deadline = performance.now() + duration;
      const prepared = await this.#http.prepare(world, operation, 0, encoded, options);
      let result: Promise<Wire>;
      try {
        signal(options.signal); const remaining = Math.ceil(deadline - performance.now());
        if (remaining <= 0) throw new TimeoutError("request timed out during upload");
        result = this.#sendRequest(world, operation, prepared.operation, prepared.body, { ...options, timeoutMs: remaining }, validate, control, onAbandon, onSent);
      } catch (error) { this.#http.withdraw(prepared.token); throw error; }
      return await result;
    }
    return await this.#sendRequest(world, operation, operation, encoded, options, validate, control, onAbandon, onSent);
  }
  #sendRequest(world: bigint | null, operation: number, wireOperation: number, body: Uint8Array, options: RequestOptions,
    validate: ReplyValidator, control: boolean | "stream", onAbandon?: (id: bigint) => void, onSent?: (id: bigint) => void): Promise<Wire> {
    const duration = timeout(options.timeoutMs, this.#timeout); signal(options.signal);
    if (this.#closed || this.#socket.readyState !== WebSocket.OPEN) throw new ClosedError("connection closed");
    if (control === "stream" ? this.#streamRequests >= 8 : control ? this.#controls >= 8 :
      this.#pending.size - this.#controls - this.#streamRequests >= this.#maxPending) throw new BusyError("pending request limit");
    if (this.#next > MAX_ID) { this.close(); throw new ClosedError("request ID space exhausted"); }
    const id = this.#next;
    const frame = encode([1n, 0n, id, world === null ? [] : [world], BigInt(wireOperation), body], this.#limits);
    if (this.#socket.bufferedAmount > this.#limits.maxBytes - frame.length) throw new BusyError("outgoing socket byte limit");
    this.#next++;
    return new Promise<Wire>((resolve, reject) => {
      // Cancellation stops the caller's wait, not an already-sent mutation. Keep the
      // correlation/admission slot until the actual reply or disconnect; never replay.
      const abandon = (error: Error): void => {
        if (pending.abandoned) return;
        pending.abandoned = error; pending.download?.abort(error); cleanup(); reject(error); onAbandon?.(id);
      };
      const cancelled = (): void => abandon(new CancelledError("request cancelled"));
      const timer = setTimeout(() => abandon(new TimeoutError("request timed out")), duration);
      const cleanup = (): void => { clearTimeout(timer); options.signal?.removeEventListener("abort", cancelled); };
      const pending: Pending = { world, operation, resolve, reject, cleanup, validate, download: undefined, received: false, abandoned: undefined,
        deadline: performance.now() + duration, control, abandon };
      if (control === "stream") this.#streamRequests++; else if (control) this.#controls++;
      this.#pending.set(id, pending);
      options.signal?.addEventListener("abort", cancelled, { once: true });
      try { onSent?.(id); this.#socket.send(new Uint8Array(frame).buffer); } catch { this.#fail(new ClosedError("send failed")); }
    });
  }
  async #respond(id: bigint, world: bigint, kind: 1 | 2, body: Wire, options: RequestOptions = {}): Promise<void> {
    const data = encode(body, kind === 1 && this.#http ? this.#callLimits : this.#limits);
    if (kind === 1 && this.#http && data.length > Math.floor(this.#limits.maxBytes / 2)) {
      const prepared = await this.#http.prepare(world, 22, kind, data, options);
      try { signal(options.signal); this.#send([1n, BigInt(kind), id, [world], BigInt(prepared.operation), prepared.body]); }
      catch (error) { this.#http.withdraw(prepared.token); throw error; }
    } else this.#send([1n, BigInt(kind), id, [world], 22n, data]);
  }
  #download(world: bigint | null, operation: number, kind: bigint, id: bigint, descriptor: Wire): void {
    check(this.#ready && this.#http && world !== null && this.#handles.includes(world) && id > 0n
      && ((kind === 0n && operation === 22) || (kind === 1n && operation === 20)), "invalid HTTP reference context");
    this.#http.descriptor(descriptor);
    if (kind === 0n) {
      check(this.#execution, "HTTP dispatch has no execution driver"); const execution = this.#execution;
      const abort = execution.reserve(id, world);
      void this.#http.download(world, operation, Number(kind), id, descriptor, this.#callLimits, { signal: abort }).then(body => {
        if (!this.#closed) execution.dispatch(id, world, body, true);
      }).catch(async error => {
        if (this.#closed) return;
        execution.discard(id, world);
        await this.#respond(id, world, 2, [error instanceof CancelledError ? "cancelled" : "transfer_failed", "HTTP dispatch preparation failed"]);
      }).catch(() => this.#fail(new ProtocolError("HTTP dispatch failed")));
    } else {
      const pending = this.#pending.get(id);
      check(pending && !pending.received && pending.world === world && pending.operation === operation, "HTTP reply correlation mismatch");
      pending.received = true; pending.download = new AbortController();
      if (pending.abandoned) pending.download.abort(pending.abandoned);
      const duration = Math.max(1, Math.ceil(pending.deadline - performance.now()));
      void this.#http.download(world, operation, Number(kind), id, descriptor, this.#callLimits, { signal: pending.download.signal, timeoutMs: duration }).then(body => {
        if (!this.#closed) this.#reply(pending, id, kind, body);
      }).catch(error => {
        if (this.#closed) return;
        this.#finish(pending, id, descriptor, error instanceof Error ? error : new ProtocolError("HTTP download failed"));
      });
    }
  }
  #receive(data: unknown): void {
    if (this.#closed) return;
    check(data instanceof ArrayBuffer, "expected a binary WebSocket message");
    const envelope = array(decode(new Uint8Array(data), this.#limits), 6);
    check(envelope[0] === 1n); const kind = uint(envelope[1], 3n), id = uint(envelope[2]);
    const worlds = array(envelope[3]); check(worlds.length <= 1);
    const world = worlds.length ? uint(worlds[0], MAX_ID, true) : null;
    const wireOperation = Number(uint(envelope[4], 65535n)), operation = wireOperation & ~BULK, body = decode(bytes(envelope[5]), this.#limits);
    if (wireOperation & BULK) { this.#download(world, operation, kind, id, body); return; }
    if (kind === 0n) {
      check(this.#ready && world !== null && this.#handles.includes(world) && operation === 22 && this.#execution);
      this.#execution.dispatch(id, world, body); return;
    }
    if (kind === 3n) {
      check(this.#ready && id === 0n && world !== null && this.#handles.includes(world));
      if (operation === 100) { lifecycleFields(body); this.#observations.broadcast(world, body); return; }
      if (operation >= 102 && operation <= 105 || operation === 112) { this.#observations.notify(world, operation, body); return; }
      if (operation >= 106 && operation <= 111) { this.#streams.notify(world, operation, body); return; }
      check(operation === 101 && this.#execution); this.#execution.cancel(world, body); return;
    }
    check(kind === 1n || kind === 2n);
    const pending = this.#pending.get(id);
    check(pending && !pending.received && pending.world === world && pending.operation === operation, "reply correlation mismatch");
    pending.received = true;
    this.#reply(pending, id, kind, body);
  }
  #finish(pending: Pending, id: bigint, body: Wire, error?: Error): void {
    if (this.#pending.get(id) !== pending) return;
    this.#pending.delete(id); pending.cleanup();
    if (pending.control === "stream") this.#streamRequests--; else if (pending.control) this.#controls--;
    if (error) pending.reject(error); else pending.resolve(body);
  }
  #reply(pending: Pending, id: bigint, kind: bigint, body: Wire): void {
    const finish = (error?: Error): void => this.#finish(pending, id, body, error);
    // Validate errors before removing their pending entry so malformed replies also reject it.
    let error: RemoteError | undefined;
    if (kind === 2n) {
      const fields = array(body, 2); check(typeof fields[0] === "string" && typeof fields[1] === "string");
      error = new RemoteError(fields[0], fields[1]);
    } else {
      const validation = pending.validate(body, () => {
        if (this.#closed) throw new ClosedError("connection closed");
        if (pending.abandoned) throw pending.abandoned;
        if (performance.now() >= pending.deadline) {
          const error = new TimeoutError("request timed out"); pending.abandon(error); throw error;
        }
      }, id);
      if (validation !== undefined) {
        void validation.then(() => finish(), error => {
          if (this.#pending.get(id) !== pending) return;
          // A complete wire response can fail asynchronous canonical verification
          // without publishing metadata or poisoning a previously verified view.
          if (error instanceof ValueError || error instanceof CancelledError || error instanceof TimeoutError || error instanceof ClosedError) finish(error);
          else this.#fail(error instanceof ProtocolError ? error : new ProtocolError("invalid server message"));
        });
        return;
      }
    }
    finish(error);
  }
}

const revisions = new WeakMap<Revision, { world: World; entity: Entity; typeId: string; token: Uint8Array }>();
/** Opaque, session/world/entity/component-scoped conditional-write token. */
export class Revision {
  declare private readonly __revision: void;
  constructor(key: typeof KEY, world: World, entity: Entity, typeId: string, token: Uint8Array) {
    if (key !== KEY) throw new ValueError("revisions come from component reads");
    revisions.set(this, { world, entity, typeId, token: new Uint8Array(token) }); Object.freeze(this);
  }
}
export interface ComponentSnapshot<T = Record<string, unknown>> { readonly value: T | null; readonly revision: Revision; }
type Request = (operation: number, body: Wire, options?: RequestOptions, validate?: ReplyValidator) => Promise<Wire>;
/** A reflection snapshot and isolated reference context belonging to one live session. */
export class World {
  readonly blobs: Blobs;
  readonly scope: Scope; #codec: ValueCodec; #request: Request;
  #refreshIssued = 0n; #refreshApplied = 0n;
  constructor(key: typeof KEY, codec: ValueCodec, request: Request) {
    if (key !== KEY) throw new ValueError("world views come from authenticated sessions");
    this.#codec = codec; this.scope = codec.scope; this.#request = request; this.blobs = new Blobs(this); Object.freeze(this);
  }
  get codec(): ValueCodec { return this.#codec; }
  get schemas(): Schemas { return this.#codec.schemas; }
  callable(concrete: string, entity?: Entity): Callable { return new Callable(this, concrete, entity); }
  /** Broadcasts only: current starts null; inspect lifecycle explicitly when needed. */
  observeLifecycle(): LifecycleObservation { return sessionFor(this).observations.lifecycle(this); }
  subscribeQuery<const P extends readonly Projection[] = readonly []>(query: Query<P> = {}, options?: RequestOptions): Promise<QuerySubscription<P>> {
    return sessionFor(this).observations.query(this, query, options);
  }
  subscribeInstances(options?: RequestOptions): Promise<InstanceSubscription> { return sessionFor(this).observations.instances(this, options); }
  subscribeBrowse(request: BrowseRequest, options?: RequestOptions): Promise<BrowseSubscription> { return sessionFor(this).observations.browse(this, request, options); }
  async browse(request: BrowseRequest, options?: RequestOptions): Promise<BrowsePage> {
    const codec = this.codec, plan = browsePlan(codec, request); let result: BrowsePage | undefined;
    await this.#request(37, plan.body, options, body => { result = browseResult(codec, plan, body); });
    check(result); return result;
  }
  entity(id: bigint): Entity { return new Entity(this.scope, id); }
  #entity(entity: Entity): bigint {
    if (!(entity instanceof Entity) || entity.scope !== this.scope) throw new ValueError("entity belongs to a different world/session");
    return entity.id;
  }
  #component(typeId: string): string { this.schemas.component(typeId); return this.schemas.fingerprint(typeId); }
  #expected(entity: Entity, typeId: string, expected?: Revision): Wire[] {
    if (expected === undefined) return [];
    const stored = revisions.get(expected);
    if (!stored || stored.world !== this || stored.entity.id !== entity.id || stored.typeId !== typeId)
      throw new ValueError("revision belongs to a different session/world/entity/component");
    return [stored.token];
  }
  async createEntity(options: RequestOptions = {}): Promise<Entity> {
    return this.entity(uint(await this.#request(4, [], options), MAX_ID, true));
  }
  async getOrCreateEntity(key: string, existing?: Entity, options: RequestOptions = {}): Promise<Entity> {
    if (typeof key !== "string") throw new ValueError("entity key must be a string");
    return this.entity(uint(await this.#request(35, [key, existing === undefined ? 0n : this.#entity(existing)], options), MAX_ID, true));
  }
  async deleteEntity(entity: Entity, options: RequestOptions = {}): Promise<void> {
    array(await this.#request(5, [this.#entity(entity)], options), 0);
  }
  getComponent<T extends ComponentBinding>(entity: Entity, type: ComponentType<T>, options?: RequestOptions): Promise<ComponentSnapshot<T>>;
  getComponent(entity: Entity, typeId: string, options?: RequestOptions): Promise<ComponentSnapshot>;
  async getComponent(entity: Entity, type: string | ComponentType, options: RequestOptions = {}): Promise<ComponentSnapshot<unknown>> {
    const codec = this.codec, binding = typeof type === "string" ? undefined : componentType(type, codec);
    const typeId = binding ? binding.TYPE_ID : type as string;
    const id = this.#entity(entity), fingerprint = this.#component(typeId);
    const result = array(await this.#request(6, [id, typeId, fingerprint], options), 2), value = array(result[0]);
    check(value.length <= 1); const token = bytes(result[1]); check(token.length > 0);
    return Object.freeze({ value: value.length ? (binding ? binding._bindings.decode(binding, codec, bytes(value[0]))
      : codec.decodeComponent(typeId, bytes(value[0]))) : null,
      revision: new Revision(KEY, this, entity, typeId, token) });
  }
  setComponent<T extends ComponentBinding>(entity: Entity, type: ComponentType<T>, value: NoInfer<T>, expected?: Revision, options?: RequestOptions): Promise<void>;
  setComponent(entity: Entity, typeId: string, value: unknown, expected?: Revision, options?: RequestOptions): Promise<void>;
  async setComponent(entity: Entity, type: string | ComponentType, value: unknown, expected?: Revision, options: RequestOptions = {}): Promise<void> {
    const codec = this.codec, binding = typeof type === "string" ? undefined : componentType(type, codec);
    const typeId = binding ? binding.TYPE_ID : type as string;
    const id = this.#entity(entity), fingerprint = this.#component(typeId), revision = this.#expected(entity, typeId, expected);
    const data = binding ? binding._bindings.encodeComponent(binding, value as ComponentBinding, codec) : codec.encodeComponent(typeId, value);
    array(await this.#request(7, [id, typeId, fingerprint, data, revision], options), 0);
  }
  async removeComponent(entity: Entity, type: string | ComponentType, expected?: Revision, options: RequestOptions = {}): Promise<boolean> {
    const binding = typeof type === "string" ? undefined : componentType(type, this.codec), typeId = binding ? binding.TYPE_ID : type as string;
    const id = this.#entity(entity), fingerprint = this.#component(typeId), revision = this.#expected(entity, typeId, expected);
    const result = await this.#request(8, [id, typeId, fingerprint, revision], options);
    check(typeof result === "boolean"); return result;
  }
  async query<const P extends readonly Projection[] = readonly []>(query: Query<P> = {}, options: RequestOptions = {}): Promise<QueryResult<P>> {
    const codec = this.codec, plan = queryPlan(codec, query); let result: QueryResult<P> | undefined;
    await this.#request(9, plan.body, options, body => { result = queryResult<P>(codec, plan, body); });
    check(result); return result;
  }
  async #relationship(action: bigint, source: Entity, typeId: string, target: Entity, options: RequestOptions): Promise<boolean> {
    const first = this.#entity(source), last = this.#entity(target);
    if (this.schemas.declaration(typeId).kind !== "relationship") throw new ValueError("expected a relationship declaration");
    const result = await this.#request(18, [action, first, typeId, last], options, body => check(typeof body === "boolean"));
    check(typeof result === "boolean"); return result;
  }
  async addRelationship(source: Entity, typeId: string, target: Entity, options: RequestOptions = {}): Promise<boolean> {
    return await this.#relationship(0n, source, typeId, target, options);
  }
  async removeRelationship(source: Entity, typeId: string, target: Entity, options: RequestOptions = {}): Promise<boolean> {
    return await this.#relationship(1n, source, typeId, target, options);
  }
  async relationships(options: RequestOptions = {}): Promise<readonly Relationship[]> {
    const codec = this.codec; let result: readonly Relationship[] | undefined;
    await this.#request(18, [2n, 0n, "", 0n], options, body => { result = relationshipResult(codec, body); });
    check(result); return result;
  }
  #declaration(typeId: string, kind: "behaviour" | "service" | "system"): string {
    if (this.schemas.declaration(typeId).kind !== kind) throw new ValueError(`expected a ${kind} declaration`);
    return typeId;
  }
  async attachBehaviour(entity: Entity, typeId: string, options: RequestOptions = {}): Promise<void> {
    await this.#request(10, [this.#entity(entity), this.#declaration(typeId, "behaviour")], options);
  }
  async detachBehaviour(entity: Entity, typeId: string, options: RequestOptions = {}): Promise<boolean> {
    const result = await this.#request(11, [this.#entity(entity), this.#declaration(typeId, "behaviour")], options);
    check(typeof result === "boolean"); return result;
  }
  async #singleton(kind: "service" | "system", typeId: string, remove: boolean, options: RequestOptions): Promise<Wire> {
    return await this.#request(remove ? 13 : 12, [kind === "service" ? 0n : 1n, this.#declaration(typeId, kind)], options);
  }
  async declareService(typeId: string, options: RequestOptions = {}): Promise<void> { await this.#singleton("service", typeId, false, options); }
  async declareSystem(typeId: string, options: RequestOptions = {}): Promise<void> { await this.#singleton("system", typeId, false, options); }
  async removeService(typeId: string, options: RequestOptions = {}): Promise<boolean> {
    const result = await this.#singleton("service", typeId, true, options); check(typeof result === "boolean"); return result;
  }
  async removeSystem(typeId: string, options: RequestOptions = {}): Promise<boolean> {
    const result = await this.#singleton("system", typeId, true, options); check(typeof result === "boolean"); return result;
  }
  async lifecycle(action: LifecycleAction = LifecycleAction.Inspect, options: RequestOptions = {}): Promise<LifecycleStatus> {
    if (!Number.isInteger(action) || action < 0 || action > 3) throw new ValueError("invalid lifecycle action");
    let result: LifecycleStatus | undefined;
    await this.#request(16, [BigInt(action)], options, body => { result = lifecycleResult(this.scope, body); });
    check(result); return result;
  }
  async instances(entity?: Entity, options: RequestOptions = {}): Promise<Instances> {
    const codec = this.codec, selected = entity === undefined ? [] : [this.#entity(entity)]; let result: Instances | undefined;
    await this.#request(19, [selected], options, body => { result = instanceResult(codec, entity, body); });
    check(result); return result;
  }
  async installSchemas(sources: readonly string[], options: RequestOptions = {}): Promise<void> {
    await this.#request(3, installBody(sources, this.codec.limits), options);
  }
  async ensureSchema(sources: readonly (readonly [string, string, string])[], options: RequestOptions = {}): Promise<void> {
    if (!Array.isArray(sources) || !sources.length || sources.some(row => !Array.isArray(row) || row.length !== 3 || row.some(value => typeof value !== "string")))
      throw new ValueError("expected exact package, fingerprint and source rows");
    array(await this.#request(36, [sources.map(row => [...row])], options), 0);
    await this.refreshSchemas(options);
  }
  async schemaSources(options: RequestOptions = {}): Promise<readonly SchemaSource[]> {
    const codec = this.codec, known = installedPackages(codec.schemas); let result: readonly SchemaSource[] | undefined;
    await this.#request(33, [], options, body => { result = sourceResult(body, known, codec.limits); });
    check(result); return result;
  }
  async refreshSchemas(options: RequestOptions = {}): Promise<Schemas> {
    const epoch = ++this.#refreshIssued, codec = this.codec;
    let result: Schemas | undefined;
    await this.#request(2, [], options, async (body, active) => {
      const schemas = await Schemas.fromRows(reflectionRows(body), codec.limits);
      requireExtension(codec.schemas, schemas); active();
      if (epoch > this.#refreshApplied) {
        requireExtension(this.schemas, schemas);
        this.#codec = new ValueCodec(schemas, this.scope, codec.limits); this.#refreshApplied = epoch;
      }
      result = this.schemas;
    });
    check(result); return result;
  }
}
