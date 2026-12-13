/** Invocation-owned live channels. Reading the socket never awaits application work. */
import { textBytes } from "./cbor.js";
import type { Wire } from "./cbor.js";
import type { InvokeOptions, World } from "./client.js";
import { BusyError, CancelledError, ClosedError, FrameworkError, RemoteError, TimeoutError, ValueError } from "./errors.js";
import { array, bytes, check, MAX_ID, uint } from "./protocol.js";
import type { ValueType } from "./schema.js";
import type { SessionControl } from "./session-control.js";
import { CallValueCodec, ValueCodec } from "./values.js";
import type { Entity, StreamValue } from "./values.js";

const KEY = Symbol("stream endpoint"), MAX_CALLS = 32, MAX_CHANNELS = 256, PER_CALL = 16, WINDOW = 8;
export class StreamError extends FrameworkError {
  constructor(readonly reason: string) { super(`stream ended: ${reason}`); }
}
class Deferred<T> {
  readonly promise: Promise<T>; resolve!: (value: T) => void; reject!: (error: Error) => void;
  constructor() { this.promise = new Promise((resolve, reject) => { this.resolve = resolve; this.reject = reject; }); void this.promise.catch(() => {}); }
}
class Pulse {
  #waiters = new Set<() => void>();
  wait(): Promise<void> { return new Promise(resolve => this.#waiters.add(resolve)); }
  wake(): void { for (const resolve of this.#waiters) resolve(); this.#waiters.clear(); }
}
type Packet = { data: Uint8Array } | { failure: string | undefined };
class Endpoint {
  readonly changed = new Pulse(); packets: Packet[] = []; taken = false; busy = false; closing = false; eof = false; done = false;
  credit = 0n; granted = 0n; sequence = 0n; allowance = 0; queuedCredit = 0;
  constructor(readonly call: Invocation, readonly producer: number, readonly id: bigint, readonly maxBytes: number, readonly window: number) {}
  get key(): Wire[] { return [this.call.dispatch, BigInt(this.producer), this.id]; }
  get token(): string { return `${this.producer}/${this.id}`; }
}
class Invocation {
  readonly preparation = new AbortController();
  request = 0n; dispatch = 0n; reason: string | undefined; authoritative = false; replied = false; claims = 0;
  readonly result = new Deferred<unknown>(); readonly admitted = new Deferred<StreamScope>(); readonly ended = new Deferred<string>();
  readonly changed = new Pulse(); readonly declarations = new Map<string, ValueType>(); readonly endpoints = new Map<string, Endpoint>();
  readonly operations = new Set<(error: Error) => void>();
  readonly codec: CallValueCodec; readonly publicScope: StreamScope;
  timer: ReturnType<typeof setTimeout> | undefined; grace: ReturnType<typeof setTimeout> | undefined;
  cancelPromise: Promise<void> | undefined; abort: (() => void) | undefined;
  attached = false; cancelKeys: Wire[][] = [];
  onEnd: ((reason: string, authoritative: boolean) => void) | undefined;
  constructor(readonly hub: Streams, readonly world: World, readonly resultType: ValueType, readonly options: InvokeOptions, readonly role: 0 | 1 = 0) {
    this.codec = new CallValueCodec(world.schemas, world.scope, hub.session.callCodec(world.codec).limits, PER_CALL); this.publicScope = new StreamScope(KEY, this);
  }
  check(): void { if (this.reason !== undefined) throw new StreamError(this.reason); }
  declare(producer: number, values: readonly StreamValue[]): void {
    const keys = values.map(value => `${producer}/${value.id}`);
    check(new Set(keys).size === keys.length && keys.every(key => !this.declarations.has(key)) &&
      this.declarations.size + keys.length <= PER_CALL, "duplicate/retired stream handle or declaration limit");
    values.forEach((value, i) => this.declarations.set(keys[i]!, value.element)); this.changed.wake();
  }
  sent(id: bigint, deadline: number): void {
    this.request = id; this.hub.install(this);
    this.timer = setTimeout(() => { void this.cancel("deadline_exceeded"); }, deadline);
    this.abort = () => { void this.cancel("local_cancelled"); };
    this.options.signal?.addEventListener("abort", this.abort, { once: true });
  }
  end(reason: string, authoritative = false): void {
    if (authoritative) {
      this.authoritative = true; clearTimeout(this.timer); clearTimeout(this.grace);
      if (this.abort) this.options.signal?.removeEventListener("abort", this.abort);
      this.hub.retire(this);
    }
    const first = this.reason === undefined;
    if (first) this.reason = reason;
    this.onEnd?.(this.reason!, authoritative);
    if (!first) return;
    this.ended.resolve(reason);
    if (!this.replied) this.result.reject(new StreamError(reason));
    if (!this.dispatch) this.admitted.reject(new StreamError(reason));
    for (const endpoint of this.endpoints.values()) { endpoint.packets = []; endpoint.changed.wake(); }
    this.endpoints.clear(); this.declarations.clear(); this.changed.wake();
    if (reason !== "completed") for (const reject of this.operations) reject(new StreamError(reason));
    this.operations.clear();
  }
  refuse(error: Error): void {
    this.result.reject(error); this.admitted.reject(error);
    if (!this.dispatch) this.end("invocation_rejected", true); else void this.cancel("invocation_failed");
  }
  cancel(reason = "local_cancelled"): Promise<void> {
    if (this.cancelPromise) return this.cancelPromise;
    if (this.authoritative || this.reason !== undefined) return Promise.resolve();
    if (!this.request && this.role === 0) { this.preparation.abort(); this.end(reason, true); return Promise.resolve(); }
    this.cancelKeys = [...this.endpoints.values()].filter(endpoint => !endpoint.done).map(endpoint => endpoint.key);
    if (this.role === 1 && !this.cancelKeys.length) return Promise.reject(new ValueError("callee cancellation requires an open channel; reject the handler to fail before opening"));
    const key = this.cancelKeys[0];
    this.end(reason);
    if (this.role === 0) this.preparation.abort();
    this.grace = setTimeout(() => this.hub.closeSession(), 5000);
    this.cancelPromise = this.hub.control(this, key ? 32 : 21, key ? [key] : [this.request]);
    void this.cancelPromise.catch(() => {}); return this.cancelPromise;
  }
  async claim(id: bigint, producer: number): Promise<Endpoint> {
    if (typeof id !== "bigint" || id <= 0n || id > MAX_ID) throw new ValueError("stream ID must be a nonzero u64 bigint");
    this.check(); if (this.claims >= PER_CALL) throw new BusyError("stream endpoint wait limit"); this.claims++;
    try {
      while (true) {
        this.check(); const endpoint = this.endpoints.get(`${producer}/${id}`);
        if (endpoint && this.declarations.has(endpoint.token)) {
          if (endpoint.taken) throw new ValueError("stream endpoint already taken"); endpoint.taken = true; return endpoint;
        }
        await this.changed.wait();
      }
    } finally { this.claims--; }
  }
  element(endpoint: Endpoint): ValueType { const type = this.declarations.get(endpoint.token); check(type); return type; }
  itemCodec(endpoint: Endpoint): CallValueCodec {
    return new CallValueCodec(this.codec.schemas, this.codec.scope, { ...this.codec.limits, maxBytes: Math.min(this.codec.limits.maxBytes, endpoint.maxBytes) }, PER_CALL);
  }
  operation(operation: number, body: Wire): Promise<void> {
    this.check();
    return new Promise((resolve, reject) => {
      this.operations.add(reject);
      void this.hub.session.request(this.world.scope.world, operation, body, {}, body => { array(body, 0); }, "stream",
        () => { void this.cancel("stream_operation_timeout"); }).then(() => resolve(), reject).finally(() => this.operations.delete(reject));
    });
  }
}

export class StreamCall {
  #call: Invocation;
  constructor(key: typeof KEY, call: Invocation) { if (key !== KEY) throw new ValueError("calls come from callable.start"); this.#call = call; Object.freeze(this); }
  get result(): Promise<unknown> { return this.#call.result.promise; }
  streams(): Promise<StreamScope> { return this.#call.admitted.promise; }
  cancel(): Promise<void> { return this.#call.cancel(); }
}
export class StreamScope {
  #call: Invocation;
  constructor(key: typeof KEY, call: Invocation) { if (key !== KEY) throw new ValueError("scopes come from admitted calls"); this.#call = call; Object.freeze(this); }
  get world(): World { return this.#call.world; }
  /** Immutable schema/reference context captured when the call was admitted. */
  get codec(): ValueCodec { return new ValueCodec(this.#call.codec.schemas, this.#call.codec.scope, this.#call.codec.limits); }
  get reason(): string | undefined { return this.#call.reason; }
  ended(): Promise<string> { return this.#call.ended.promise; }
  cancel(): Promise<void> { return this.#call.cancel(); }
  async sender(id: bigint): Promise<StreamSender> { return new StreamSender(KEY, await this.#call.claim(id, this.#call.role)); }
  async receiver(id: bigint): Promise<StreamReceiver> { return new StreamReceiver(KEY, await this.#call.claim(id, 1 - this.#call.role)); }
}
export class StreamSender {
  #endpoint: Endpoint;
  constructor(key: typeof KEY, endpoint: Endpoint) { if (key !== KEY) throw new ValueError("senders come from a stream scope"); this.#endpoint = endpoint; Object.freeze(this); }
  get id(): bigint { return this.#endpoint.id; }
  get element(): ValueType { return this.#endpoint.call.element(this.#endpoint); }
  async send(value: unknown): Promise<void> {
    const endpoint = this.#endpoint, call = endpoint.call; call.check();
    if (endpoint.done) throw new StreamError("channel_closed");
    if (endpoint.busy) throw new BusyError("stream operation already pending");
    const codec = call.itemCodec(endpoint), data = codec.encode(call.element(endpoint), value), declarations = codec.decode(call.element(endpoint), data).streams;
    endpoint.busy = true;
    try {
      while (endpoint.credit === 0n) { await endpoint.changed.wait(); call.check(); }
      call.check(); call.declare(call.role, declarations);
      const sequence = uint(endpoint.sequence + 1n, undefined, true); endpoint.credit--;
      try { await call.operation(29, [endpoint.key, sequence, data]); endpoint.sequence = sequence; }
      catch (error) { void call.cancel("stream_send_failed"); throw error; }
    } finally { endpoint.busy = false; }
  }
  close(): Promise<void> { return this.#finish(); }
  fail(reason: string): Promise<void> {
    if (typeof reason !== "string" || /[\uD800-\uDFFF]/u.test(reason) || textBytes(reason).length > 256) return Promise.reject(new ValueError("invalid stream failure text"));
    return this.#finish(reason);
  }
  async #finish(reason?: string): Promise<void> {
    const endpoint = this.#endpoint, call = endpoint.call;
    if (endpoint.done) return; call.check();
    if (endpoint.busy) throw new BusyError("stream operation already pending"); endpoint.busy = true; endpoint.closing = true;
    try {
      await call.operation(30, [endpoint.key, uint(endpoint.sequence + 1n, undefined, true), reason === undefined ? [] : [reason]]);
      endpoint.done = true; endpoint.eof = true;
    } catch (error) { void call.cancel("stream_send_failed"); throw error; }
    finally { endpoint.busy = false; }
  }
  cancel(): Promise<void> { return this.#endpoint.call.cancel(); }
}
export class StreamReceiver implements AsyncIterableIterator<unknown> {
  #endpoint: Endpoint;
  constructor(key: typeof KEY, endpoint: Endpoint) { if (key !== KEY) throw new ValueError("receivers come from a stream scope"); this.#endpoint = endpoint; Object.freeze(this); }
  get id(): bigint { return this.#endpoint.id; }
  get element(): ValueType { return this.#endpoint.call.element(this.#endpoint); }
  [Symbol.asyncIterator](): AsyncIterableIterator<unknown> { return this; }
  async next(): Promise<IteratorResult<unknown>> {
    const endpoint = this.#endpoint, call = endpoint.call;
    if (endpoint.done) return { done: true, value: undefined }; call.check();
    if (endpoint.busy) throw new BusyError("stream read already pending"); endpoint.busy = true;
    try {
      while (!endpoint.packets.length) { await endpoint.changed.wait(); call.check(); }
      call.check(); const packet = endpoint.packets.shift()!;
      if ("failure" in packet) {
        endpoint.done = true; void call.hub.control(call, 31, [endpoint.key]).catch(() => {});
        if (packet.failure !== undefined) throw new StreamError(packet.failure);
        return { done: true, value: undefined };
      }
      try {
        const decoded = call.itemCodec(endpoint).decode(call.element(endpoint), packet.data); call.declare(1 - call.role, decoded.streams);
        if (!endpoint.eof) call.hub.grant(endpoint, 1);
        return { done: false, value: decoded.value };
      } catch (error) { void call.cancel("invalid_stream_item"); throw error; }
    } finally { endpoint.busy = false; }
  }
  async return(): Promise<IteratorResult<unknown>> { if (!this.#endpoint.done) await this.cancel(); return { done: true, value: undefined }; }
  cancel(): Promise<void> { return this.#endpoint.call.cancel(); }
}

interface Control { call: Invocation; operation: number; body: Wire; endpoint: Endpoint | undefined; count: number; done: Deferred<void>; }
/** Internal native bridge; not re-exported from the package. */
export interface CalleeStreams {
  readonly scope: StreamScope; readonly codec: ValueCodec; readonly arguments: readonly unknown[];
  encode(type: ValueType, value: unknown): Uint8Array;
  replied(): void;
}
/** Shared routing with independent caller/callee namespaces, including self-calls. */
export class Streams {
  readonly session: SessionControl; #calls = new Set<Invocation>(); #pending = new Map<bigint, Invocation>(); #scopes = new Map<string, Invocation>();
  #controls = new Map<string, Control>(); #working = false; #lastDispatch = [0n, 0n]; #calleeWorlds = new Map<bigint, World>();
  constructor(session: SessionControl) { this.session = session; }
  closeSession(): void { this.session.close(); }
  install(call: Invocation): void { this.#pending.set(call.request, call); }
  retire(call: Invocation): void { this.#calls.delete(call); if (call.dispatch) this.#scopes.delete(`${call.dispatch}/${call.role}`); }
  enableCallee(world: World): void {
    if (!this.#calleeWorlds.has(world.scope.world) && this.#calleeWorlds.size >= 64) throw new BusyError("stream implementation world limit");
    this.#calleeWorlds.set(world.scope.world, world);
  }
  disableCallee(world: World): void { this.#calleeWorlds.delete(world.scope.world); }
  hasCallee(world: bigint, dispatch: bigint): boolean {
    const call = this.#scopes.get(`${dispatch}/1`); return !!call && call.world.scope.world === world;
  }
  attachCallee(world: bigint, dispatch: bigint, parameters: ValueType, payload: Uint8Array,
    ended: (reason: string, authoritative: boolean) => void): CalleeStreams {
    const call = this.#scopes.get(`${dispatch}/1`);
    check(call && call.world.scope.world === world && !call.attached, "missing or duplicate callee stream admission");
    call.attached = true; clearTimeout(call.timer); call.onEnd = ended;
    if (call.reason !== undefined) ended(call.reason, call.authoritative);
    const decoded = call.codec.decode(parameters, payload); if (call.reason === undefined) call.declare(0, decoded.streams);
    return { scope: call.publicScope, codec: new ValueCodec(call.codec.schemas, call.codec.scope, call.codec.limits), arguments: decoded.value as unknown[],
      encode: (type, value) => {
        call.check(); const data = call.codec.encode(type, value), decoded = call.codec.decode(type, data);
        call.declare(1, decoded.streams); return data;
      }, replied: () => { call.replied = true; },
    };
  }
  start(world: World, concrete: string, entity: Entity | undefined, method: string, parameters: ValueType, result: ValueType,
    arguments_: readonly unknown[], options: InvokeOptions): StreamCall {
    if (this.session.closed) throw new ClosedError("client closed");
    if (this.#calls.size >= MAX_CALLS) throw new BusyError("stream invocation limit");
    options = Object.freeze({ ...options });
    if (options.signal !== undefined && !(options.signal instanceof AbortSignal)) throw new ValueError("invalid abort signal");
    const deadline = options.deadlineMs ?? 30000;
    if (!Number.isSafeInteger(deadline) || deadline < 1 || deadline > 0x7fffffff) throw new ValueError("invalid stream invocation deadline");
    const call = new Invocation(this, world, result, options), data = call.codec.encode(parameters, arguments_);
    // Validate lifetime uniqueness before sending, not merely while decoding the wire profile.
    const declarations = call.codec.decode(parameters, data).streams;
    if (new Set(declarations.map(value => value.id)).size !== declarations.length) throw new ValueError("duplicate argument stream handle");
    this.#calls.add(call);
    const abortPreparation = (): void => call.preparation.abort();
    options.signal?.addEventListener("abort", abortPreparation, { once: true });
    if (options.signal?.aborted) abortPreparation();
    void this.session.request(world.scope.world, 20, [entity ? 0n : 1n, entity ? [entity.id] : [], concrete,
      call.codec.schemas.fingerprint(concrete), method, data, BigInt(deadline)], { ...options, signal: call.preparation.signal }, body => {
      check(call.dispatch !== 0n, "streaming reply has no admitted scope");
      const decoded = call.codec.decode(result, bytes(array(body, 1)[0])); call.replied = true;
      if (call.reason === undefined) { call.declare(1, decoded.streams); call.result.resolve(decoded.value); }
    }, false, () => {
      const aborted = options.signal?.aborted;
      const error = aborted ? new CancelledError("stream invocation cancelled") : new TimeoutError("stream invocation result timed out");
      call.result.reject(error); if (!call.dispatch) call.admitted.reject(error);
      void call.cancel(aborted ? "local_cancelled" : "local_timeout");
    }, id => {
      call.sent(id, deadline); call.declare(0, declarations);
    }).then(() => this.#pending.delete(call.request), error => {
      this.#pending.delete(call.request); call.refuse(error instanceof Error ? error : new StreamError("invocation_failed"));
    }).finally(() => options.signal?.removeEventListener("abort", abortPreparation));
    return new StreamCall(KEY, call);
  }
  grant(endpoint: Endpoint, count: number): void {
    endpoint.queuedCredit += count;
    check(endpoint.allowance + endpoint.queuedCredit <= endpoint.window, "stream credit window overflow");
    void this.control(endpoint.call, 28, [endpoint.key], endpoint, count).catch(() => {});
  }
  control(call: Invocation, operation: number, body: Wire, endpoint?: Endpoint, count = 0): Promise<void> {
    if (this.session.closed) return Promise.reject(new ClosedError("client closed"));
    const token = `${call.role}/${call.dispatch || `pending-${call.request}`}/${operation}/${endpoint?.token ?? JSON.stringify(body, (_, value) => typeof value === "bigint" ? value.toString() : value)}`;
    const existing = this.#controls.get(token);
    if (existing) { existing.count += count; return existing.done.promise; }
    if (this.#controls.size >= MAX_CHANNELS * 3) { this.closeSession(); return Promise.reject(new BusyError("stream control queue limit")); }
    const control: Control = { call, operation, body, endpoint, count, done: new Deferred<void>() }; this.#controls.set(token, control);
    if (!this.#working) { this.#working = true; queueMicrotask(() => { void this.#pump(); }); }
    return control.done.promise;
  }
  async #pump(): Promise<void> {
    try {
      while (this.#controls.size && !this.session.closed) {
        const [token, control] = this.#controls.entries().next().value!; this.#controls.delete(token);
        const { call, operation, endpoint, count } = control;
        if ((call.reason !== undefined && operation !== 21 && operation !== 32) || (operation === 28 && endpoint?.eof)) {
          if (endpoint) endpoint.queuedCredit -= count; control.done.resolve(); continue;
        }
        try {
          await this.session.request(call.world.scope.world, operation, operation === 28 ? [endpoint!.key, BigInt(count)] : control.body, {}, body => {
            if (operation === 21) check(typeof body === "boolean"); else array(body, 0);
          }, true, () => this.closeSession(), () => {
            if (endpoint) { endpoint.queuedCredit -= count; endpoint.allowance += count; }
          }); control.done.resolve();
        } catch (error) {
          if (error instanceof RemoteError && error.code === "stream_ended") {
            // A selected channel may retire before cancellation reaches the host,
            // while sibling channels still belong to this invocation.
            if (operation === 32 && !call.authoritative) {
              try {
                if (call.role === 0) {
                  await this.session.request(call.world.scope.world, 21, [call.request], {}, body => check(typeof body === "boolean"), true, () => this.closeSession());
                } else for (const key of call.cancelKeys.slice(1)) {
                  if (call.authoritative) break;
                  try { await this.session.request(call.world.scope.world, 32, [key], {}, body => { array(body, 0); }, true, () => this.closeSession()); break; }
                  catch (error) { if (!(error instanceof RemoteError && error.code === "stream_ended")) throw error; }
                }
              } catch (failure) {
                control.done.reject(failure instanceof Error ? failure : new StreamError("control_failed")); this.closeSession(); return;
              }
            }
            control.done.resolve();
          } else { control.done.reject(error instanceof Error ? error : new StreamError("control_failed")); this.closeSession(); return; }
        }
      }
    } finally { this.#working = false; }
  }
  notify(world: bigint, operation: number, body: Wire): void {
    if (operation === 106) {
      const fields = array(body, 3), request = uint(fields[0]), dispatch = uint(fields[1], undefined, true), role = Number(uint(fields[2], 1n)) as 0 | 1;
      check(dispatch > this.#lastDispatch[role]!, "invalid/reused stream scope");
      let call: Invocation;
      if (role === 0) {
        const pending = this.#pending.get(request);
        check(request > 0n && pending && pending.world.scope.world === world && pending.dispatch === 0n && !pending.authoritative, "stream scope correlation mismatch"); call = pending;
      } else {
        const view = this.#calleeWorlds.get(world);
        check(request === 0n && view && this.session.capabilities.includes(3) && this.#calls.size < MAX_CALLS, "unowned callee stream admission");
        call = new Invocation(this, view, { kind: "tuple", value: [] }, {}, 1); this.#calls.add(call);
        call.timer = setTimeout(() => this.closeSession(), 5000);
      }
      this.#lastDispatch[role] = dispatch; call.dispatch = dispatch; this.#scopes.set(`${dispatch}/${role}`, call); call.admitted.resolve(call.publicScope); return;
    }
    if (operation === 111) {
      const fields = array(body, 3), dispatch = uint(fields[0], undefined, true), role = Number(uint(fields[1], 1n)), call = this.#scopes.get(`${dispatch}/${role}`);
      check(typeof fields[2] === "string" && textBytes(fields[2]).length <= 256 && call && call.world.scope.world === world, "invalid stream scope terminal");
      if (fields[2] === "completed" && call.reason === undefined) check(call.replied && call.declarations.size === call.endpoints.size &&
        [...call.declarations.keys()].every(key => call.endpoints.has(key)) &&
        [...call.endpoints.values()].every(e => e.done || (e.producer === call.role && e.closing)), "premature stream completion");
      call.end(fields[2], true); return;
    }
    const fields = array(body, operation === 107 ? 4 : operation === 108 ? 2 : 3), key = array(fields[0], 3);
    const dispatch = uint(key[0], undefined, true), producer = Number(uint(key[1], 1n)), id = uint(key[2], undefined, true);
    const role = operation === 107 ? Number(uint(fields[1], 1n)) : operation === 108 ? producer : 1 - producer;
    const call = this.#scopes.get(`${dispatch}/${role}`);
    check(call && call.world.scope.world === world, "unknown stream scope/world");
    const local = `${producer}/${id}`;
    if (operation === 107) {
      const maxBytes = Number(uint(fields[2], 0xffffffffn, true)), window = Number(uint(fields[3], 256n, true));
      check(maxBytes <= Math.floor(call.world.codec.limits.maxBytes / 2), "stream item cap exceeds local frame limit");
      if (call.reason !== undefined) return;
      check(!call.endpoints.has(local) && call.endpoints.size < PER_CALL && [...this.#scopes.values()].reduce((n, c) => n + c.endpoints.size, 0) < MAX_CHANNELS, "stream channel limit or duplicate open");
      check(producer !== role || call.declarations.has(local), "undeclared producer stream");
      const endpoint = new Endpoint(call, producer, id, maxBytes, producer !== role ? Math.min(window, WINDOW) : window); call.endpoints.set(local, endpoint);
      if (producer !== role) this.grant(endpoint, endpoint.window); call.changed.wake(); return;
    }
    const endpoint = call.endpoints.get(local);
    if (operation === 108) {
      check(producer === role); const total = uint(fields[1]); if (call.reason !== undefined) return;
      check(endpoint); const delta = total - endpoint.granted;
      check(delta >= 0n && delta <= BigInt(endpoint.window) && endpoint.credit + delta <= BigInt(endpoint.window), "invalid cumulative stream credit");
      endpoint.granted = total; endpoint.credit += delta; endpoint.changed.wake(); return;
    }
    check(producer !== role); const sequence = uint(fields[1], undefined, true);
    let packet: Packet;
    if (operation === 109) packet = { data: bytes(fields[2]) };
    else {
      check(operation === 110); const failure = array(fields[2]); check(failure.length <= 1);
      check(!failure.length || (typeof failure[0] === "string" && textBytes(failure[0]).length <= 256));
      packet = { failure: failure[0] as string | undefined };
    }
    if (call.reason !== undefined) return;
    check(endpoint && !endpoint.eof && sequence === endpoint.sequence + 1n, "invalid stream endpoint/sequence"); endpoint.sequence = sequence;
    if ("data" in packet) { check(packet.data.length <= endpoint.maxBytes && endpoint.allowance > 0, "stream data exceeds bytes/credit"); endpoint.allowance--; }
    else endpoint.eof = true;
    check(endpoint.packets.length < endpoint.window + 1, "stream receive queue limit"); endpoint.packets.push(packet); endpoint.changed.wake();
  }
  close(): void {
    for (const call of this.#calls) call.end("transport_disconnected", true);
    for (const control of this.#controls.values()) control.done.reject(new ClosedError("client closed"));
    this.#calls.clear(); this.#pending.clear(); this.#scopes.clear(); this.#controls.clear(); this.#calleeWorlds.clear();
  }
}
