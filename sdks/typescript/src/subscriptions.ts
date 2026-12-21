/** Bounded session-local observations; continuity loss invalidates retained state. */
import { encode } from "./cbor.js";
import type { Wire } from "./cbor.js";
import type { RequestOptions, World } from "./client.js";
import { BusyError, ClosedError, FrameworkError } from "./errors.js";
import { array, bytes, check, uint } from "./protocol.js";
import { queryPlan, queryResult } from "./queries.js";
import type { Projection, Query, QueryResult, QueryRow } from "./queries.js";
import type { SessionControl } from "./session-control.js";
import { Entity } from "./values.js";
import { instanceResult, lifecycleResult } from "./world-state.js";
import type { Instances, LifecycleStatus } from "./world-state.js";
import { browsePlan, browseResult } from "./browse.js";
import type { BrowseRequest, BrowsePage } from "./browse.js";

const KEY = Symbol("observation"), CAPACITY = 8, MAX_FEEDS = 16;
export class ObservationEnded extends FrameworkError {
  constructor(readonly code: "resync_required" | "event_gap", readonly cause: string) { super(`${code}: ${cause}`); }
}
export interface QueryChange<P extends readonly Projection[] = readonly string[]> {
  readonly sequence: bigint;
  readonly added: readonly QueryRow<P>[];
  readonly removed: readonly Entity[];
  readonly updated: readonly QueryRow<P>[];
}
export interface InstanceChange { readonly sequence: bigint; readonly snapshot: Instances; }
export interface ApplicationEvent<T = unknown> { readonly sequence: bigint; readonly payload: T; }
export type EventSubscription<T = unknown> = Observation<ApplicationEvent<T>, null>;
export type QuerySubscription<P extends readonly Projection[] = readonly string[]> = Observation<QueryChange<P>, QueryResult<P>>;
export type InstanceSubscription = Observation<InstanceChange, Instances>;
export interface BrowseChange { readonly sequence: bigint; readonly snapshot: BrowsePage; }
export type BrowseSubscription = Observation<BrowseChange, BrowsePage>;
export type LifecycleObservation = Observation<LifecycleStatus>;

/** Async iteration yields changes, not the initial snapshot. Explicitly close unused feeds. */
export class Observation<T, S = T> implements AsyncIterableIterator<T> {
  #current: S | null = null; #sequence = 0n; #active = true; #error: Error | undefined;
  #queue: T[] = []; #waiter: { resolve: (value: IteratorResult<T>) => void; reject: (error: Error) => void } | undefined;
  #cancel: (options?: RequestOptions) => Promise<boolean>; #closing: Promise<boolean> | undefined;
  constructor(key: typeof KEY, cancel: (options?: RequestOptions) => Promise<boolean>) {
    check(key === KEY, "observations come from live SDK worlds"); this.#cancel = cancel; Object.freeze(this);
  }
  get current(): S | null { return this.#current; }
  get sequence(): bigint { return this.#sequence; }
  get active(): boolean { return this.#active; }
  get error(): Error | undefined { return this.#error; }
  [Symbol.asyncIterator](): AsyncIterableIterator<T> { return this; }
  next(): Promise<IteratorResult<T>> {
    if (!this.#active) return this.#error ? Promise.reject(this.#error) : Promise.resolve({ done: true, value: undefined });
    if (this.#queue.length) return Promise.resolve({ done: false, value: this.#queue.shift()! });
    if (this.#waiter) return Promise.reject(new BusyError("only one pending observation read is allowed"));
    return new Promise((resolve, reject) => { this.#waiter = { resolve, reject }; });
  }
  close(options?: RequestOptions): Promise<boolean> { return this.#closing ??= this.#cancel(options); }
  async return(): Promise<IteratorResult<T>> { await this.close(); return { done: true, value: undefined }; }
  /** @internal */ initialize(key: typeof KEY, value: S): void { check(key === KEY); this.#current = value; }
  /** @internal */ deliver(key: typeof KEY, sequence: bigint, value: T, current: S): boolean {
    check(key === KEY); this.#sequence = sequence;
    if (!this.#active) return true;
    if (!this.#waiter && this.#queue.length === CAPACITY) return false;
    this.#current = current;
    const waiter = this.#waiter; this.#waiter = undefined;
    if (waiter) waiter.resolve({ done: false, value }); else this.#queue.push(value);
    return true;
  }
  /** @internal */ end(key: typeof KEY, error?: Error): void {
    check(key === KEY); if (!this.#active) return;
    this.#active = false; this.#error = error; this.#current = null; this.#queue = [];
    const waiter = this.#waiter; this.#waiter = undefined;
    if (error) waiter?.reject(error); else waiter?.resolve({ done: true, value: undefined });
  }
}

interface Entry {
  world: World; operation: 102 | 103 | 105 | 112; code: "resync_required" | "event_gap"; id: bigint; sequence: bigint; terminal: boolean;
  cancellation?: Promise<boolean>;
  initialize(body: Wire): void; change(body: Wire): boolean; end(error?: Error): void;
  release(): void;
}
/** Internal session table. All wire decoders run synchronously before reading another frame. */
export class Observations {
  #session: SessionControl; #entries = new Map<bigint, Entry>();
  #lifecycle = new Map<LifecycleObservation, World>(); #reserved = 0;
  constructor(session: SessionControl) { this.#session = session; }
  #admit(): void {
    if (this.#session.closed) throw new ClosedError("client closed");
    if (this.#reserved + this.#entries.size + this.#lifecycle.size >= MAX_FEEDS) throw new BusyError("observation limit");
  }
  lifecycle(world: World): LifecycleObservation {
    this.#admit();
    const feed = new Observation<LifecycleStatus>(KEY, async () => {
      const removed = this.#lifecycle.delete(feed); feed.end(KEY); return removed;
    });
    this.#lifecycle.set(feed, world); return feed;
  }
  broadcast(world: bigint, body: Wire): void {
    // The transport validates broadcasts even when nobody watches this world.
    for (const [feed, view] of this.#lifecycle) if (view.scope.world === world) {
      const status = lifecycleResult(view.scope, body);
      if (!feed.deliver(KEY, status.generation, status, status)) {
        feed.end(KEY, new ObservationEnded("resync_required", "local_overflow")); this.#lifecycle.delete(feed);
      }
    }
  }
  async query<const P extends readonly Projection[]>(world: World, query: Query<P>, options?: RequestOptions): Promise<QuerySubscription<P>> {
    const codec = world.codec, plan = queryPlan(codec, query);
    let rows = new Map<bigint, QueryRow<P>>();
    const sizes = new Map<bigint, { bytes: number; items: number }>(); let retainedBytes = 0, retainedItems = 0;
    const columnsBytes = encode(plan.columns.map(column => [column.typeId, column.fingerprint]), codec.limits).length;
    const rowSizes = (raw: Wire | undefined): readonly { bytes: number; items: number }[] => array(raw).map(row => ({
      bytes: encode(row, codec.limits).length,
      items: 3 + array(array(row, 2)[1]).reduce<number>((count, cell) => count + 1 + array(cell).length, 0),
    }));
    const retainedLimit = (): void => {
      const header = rows.size < 24 ? 1 : rows.size < 256 ? 2 : rows.size < 65536 ? 3 : 5;
      check(rows.size <= codec.limits.maxArray && retainedBytes + columnsBytes + header + 1 <= codec.limits.maxBytes &&
        retainedItems + 3 + plan.columns.length * 3 <= codec.limits.maxItems, "retained query limit");
    };
    const feed = new Observation<QueryChange<P>, QueryResult<P>>(KEY, options => this.#cancel(entry, options));
    const entry: Entry = { world, operation: 102, code: "resync_required", id: 0n, sequence: 0n, terminal: false,
      initialize: body => {
        const snapshot = queryResult<P>(codec, plan, body);
        rows = new Map(snapshot.rows.map(row => [row.entity.id, row])); feed.initialize(KEY, snapshot);
        const costs = rowSizes(array(body, 2)[1]);
        snapshot.rows.forEach((row, i) => { const cost = costs[i]!;
          sizes.set(row.entity.id, cost); retainedBytes += cost.bytes; retainedItems += cost.items;
        }); retainedLimit();
      },
      change: body => {
        const fields = array(body, 5);
        const decodeRows = (value: Wire | undefined): readonly QueryRow<P>[] => queryResult<P>(codec, plan,
          [plan.columns.map(column => [column.typeId, column.fingerprint]), array(value)]).rows;
        const added = decodeRows(fields[2]), updated = decodeRows(fields[4]);
        let previous = 0n;
        const removed = array(fields[3]).map(value => {
          const id = uint(value); check(id > previous, "removed roots must be unique and ascending"); previous = id;
          return new Entity(codec.scope, id);
        });
        const ids = [...added.map(row => row.entity.id), ...removed.map(entity => entity.id), ...updated.map(row => row.entity.id)];
        check(new Set(ids).size === ids.length, "overlapping query change categories");
        for (const entity of removed) {
          check(rows.delete(entity.id), "removed query root was absent"); const cost = sizes.get(entity.id)!;
          retainedBytes -= cost.bytes; retainedItems -= cost.items; sizes.delete(entity.id);
        }
        const addedCosts = rowSizes(fields[2]), updatedCosts = rowSizes(fields[4]);
        added.forEach((row, i) => {
          check(!rows.has(row.entity.id), "added query root already exists"); rows.set(row.entity.id, row);
          const cost = addedCosts[i]!; sizes.set(row.entity.id, cost); retainedBytes += cost.bytes; retainedItems += cost.items;
        });
        updated.forEach((row, i) => {
          check(rows.has(row.entity.id), "updated query root was absent"); rows.set(row.entity.id, row);
          const cost = updatedCosts[i]!, old = sizes.get(row.entity.id)!;
          retainedBytes += cost.bytes - old.bytes; retainedItems += cost.items - old.items; sizes.set(row.entity.id, cost);
        });
        retainedLimit();
        const snapshot = Object.freeze({ columns: plan.columns, rows: Object.freeze([...rows.values()].sort((a, b) => a.entity.id < b.entity.id ? -1 : 1)) });
        return feed.deliver(KEY, entry.sequence, Object.freeze({ sequence: entry.sequence, added, removed: Object.freeze(removed), updated }), snapshot);
      }, end: error => feed.end(KEY, error),
      release: () => { rows.clear(); sizes.clear(); retainedBytes = 0; retainedItems = 0; },
    };
    await this.#start(entry, 23, plan.body, options); return feed;
  }
  async instances(world: World, options?: RequestOptions): Promise<InstanceSubscription> {
    const codec = world.codec;
    const feed = new Observation<InstanceChange, Instances>(KEY, options => this.#cancel(entry, options));
    const entry: Entry = { world, operation: 103, code: "resync_required", id: 0n, sequence: 0n, terminal: false,
      initialize: body => feed.initialize(KEY, instanceResult(codec, undefined, body)),
      change: body => {
        const snapshot = instanceResult(codec, undefined, array(body, 3)[2]!);
        return feed.deliver(KEY, entry.sequence, Object.freeze({ sequence: entry.sequence, snapshot }), snapshot);
      }, end: error => feed.end(KEY, error),
      release: () => {},
    };
    await this.#start(entry, 24, [], options); return feed;
  }
  async browse(world: World, request: BrowseRequest, options?: RequestOptions): Promise<BrowseSubscription> {
    const codec = world.codec, plan = browsePlan(codec, request);
    const feed = new Observation<BrowseChange, BrowsePage>(KEY, options => this.#cancel(entry, options));
    const entry: Entry = { world, operation: 112, code: "resync_required", id: 0n, sequence: 0n, terminal: false,
      initialize: body => feed.initialize(KEY, browseResult(codec, plan, body)),
      change: body => {
        const snapshot = browseResult(codec, plan, array(body, 3)[2]!);
        return feed.deliver(KEY, entry.sequence, Object.freeze({ sequence: entry.sequence, snapshot }), snapshot);
      }, end: error => feed.end(KEY, error), release: () => {},
    };
    await this.#start(entry, 38, plan.body, options); return feed;
  }
  async event<T>(world: World, body: Wire, decode: (data: Uint8Array) => T, options?: RequestOptions): Promise<EventSubscription<T>> {
    const feed = new Observation<ApplicationEvent<T>, null>(KEY, options => this.#cancel(entry, options));
    const entry: Entry = { world, operation: 105, code: "event_gap", id: 0n, sequence: 0n, terminal: false,
      initialize: body => { array(body, 0); },
      change: body => feed.deliver(KEY, entry.sequence, Object.freeze({ sequence: entry.sequence,
        payload: decode(bytes(array(body, 3)[2])) }), null),
      end: error => feed.end(KEY, error), release: () => {},
    };
    await this.#start(entry, 26, body, options); return feed;
  }
  async #start(entry: Entry, operation: number, body: Wire, options?: RequestOptions): Promise<void> {
    this.#admit(); this.#reserved++;
    try {
      await this.#session.request(entry.world.scope.world, operation, body, options, (body, active, id) => {
        const fields = array(body, 3); check(uint(fields[0], undefined, true) === id && fields[1] === 0n, "subscription correlation mismatch");
        active(); entry.initialize(fields[2]!); entry.id = id;
        this.#entries.set(id, entry);
      }, false, () => this.#session.close());
    } finally { this.#reserved--; }
  }
  async #cancel(entry: Entry, options?: RequestOptions): Promise<boolean> {
    return await (entry.cancellation ??= this.#unsubscribe(entry, options));
  }
  async #unsubscribe(entry: Entry, options?: RequestOptions): Promise<boolean> {
    if (this.#entries.get(entry.id) !== entry || this.#session.closed) { entry.end(); return false; }
    try {
      let removed = false;
      await this.#session.request(entry.world.scope.world, 25, [entry.id], options, body => {
        check(typeof body === "boolean"); removed = body;
        // Remove in the reader, before the next notification can pass the cancellation fence.
        this.#entries.delete(entry.id); entry.end(); entry.release();
      }, true);
      return removed;
    } catch (error) { this.#session.close(); throw error; }
  }
  notify(world: bigint, operation: number, body: Wire): void {
    const fields = array(body), id = uint(fields[0], undefined, true), entry = this.#entries.get(id);
    check(entry && entry.world.scope.world === world && !entry.terminal, "unknown or ended observation");
    const sequence = uint(fields[1]);
    if (operation === 104) {
      array(body, 4); check(sequence >= entry.sequence && fields[2] === entry.code &&
        (fields[3] === "slow_consumer" || fields[3] === "observation_limit"), "invalid subscription terminal");
      entry.terminal = true; this.#entries.delete(id); entry.end(new ObservationEnded(entry.code, fields[3])); entry.release(); return;
    }
    check(operation === entry.operation && sequence === entry.sequence + 1n, "observation operation or sequence mismatch");
    entry.sequence = sequence;
    if (!entry.change(body)) {
      // Discard the public observation immediately, retaining only enough validation state until the fence.
      entry.end(new ObservationEnded(entry.code, "local_overflow"));
      void this.#cancel(entry).catch(() => { /* Critical cleanup already closes the session. */ });
    }
  }
  close(error: Error): void {
    for (const entry of this.#entries.values()) { entry.end(error); entry.release(); } this.#entries.clear();
    for (const feed of this.#lifecycle.keys()) feed.end(KEY, error); this.#lifecycle.clear();
  }
}
