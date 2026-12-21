/** Live application events use public SDK feeds, independently of state observations. */
import { ObservationEnded, RemoteError, ValueError } from "@framework/world-sdk";
import type { EventSubscription, Member, World } from "@framework/world-sdk";
import { EntityDraft } from "./entity-draft.js";
import { formatValue } from "./values.js";

type Event = Extract<Member, { kind: "event" }>;
interface ReflectedEvent { readonly member: Event; readonly origin: string; }
type Feed = { close(): Promise<boolean> };
type Open = <T extends Feed>(valid: () => boolean, open: () => Promise<T>) => Promise<T | undefined>;
const MAX_ROWS = 100, MAX_TEXT = 256 * 1024;
function node<T extends HTMLElement>(id: string): T {
  const found = document.getElementById(id); if (!found) throw new Error(`Missing event UI: ${id}`); return found as T;
}
function reflectedEvents(world: World, concrete: string): ReadonlyMap<string, ReflectedEvent> {
  const todo = [concrete], seen = new Set<string>(), found = new Map<string, ReflectedEvent>(); let work = 32768;
  while (todo.length) {
    if (--work < 0 || todo.length > 32768) throw new ValueError("Event inheritance work limit exceeded.");
    const id = todo.pop()!; if (seen.has(id)) continue; seen.add(id);
    const declaration = world.schemas.declaration(id);
    for (const member of declaration.members) {
      if (--work < 0) throw new ValueError("Event contract work limit exceeded.");
      if (member.kind === "event" && !found.has(member.name)) found.set(member.name, { member, origin: id });
    }
    todo.push(...declaration.implements);
  }
  return new Map([...found].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0));
}
export class EventPanel {
  #world: World | undefined; #generation = 0; #opening = false; #feed: EventSubscription | undefined;
  #open: Open; #events: ReadonlyMap<string, ReflectedEvent> = new Map();
  #target = node<HTMLSelectElement>("event-target"); #event = node<HTMLSelectElement>("event-name"); #entity = node<HTMLInputElement>("event-entity");
  #draft = new EntityDraft(this.#entity); #sizes: number[] = []; #text = 0; #evicted = 0;
  constructor(open: Open) {
    this.#open = open;
    this.#target.onchange = () => this.#discover(); this.#event.onchange = () => this.#select();
    this.#entity.oninput = () => { this.#reset(); this.#controls(); };
    node("event-subscribe").onclick = () => { void this.#subscribe(); };
    node("event-stop").onclick = () => { this.#stop(); this.#say("Stopped. Missed events cannot be replayed; subscribe explicitly for new events."); };
    node("event-clear").onclick = () => this.#clear();
  }
  #say(text: string, kind = "info"): void { node("event-status").textContent = text; node("event-status").dataset.kind = kind; }
  #stop(): void {
    this.#generation++; this.#opening = false; const feed = this.#feed; this.#feed = undefined;
    if (feed) void feed.close().catch(() => {}); this.#controls();
  }
  #clear(): void { node("event-log").replaceChildren(); this.#sizes = []; this.#text = this.#evicted = 0; this.#count(); }
  #count(): void { node("event-count").textContent = `${this.#sizes.length} retained · ${this.#evicted} older entries removed by display limits`; }
  #reset(): void { this.#stop(); this.#clear(); node("event-source").textContent = ""; this.#say(""); }
  bind(world: World | undefined): void {
    this.#reset(); this.#world = world; this.#draft.reset(); this.#target.replaceChildren(); node("event-entities").replaceChildren(); this.schemas();
  }
  selectTarget(world: World, type: string, entity?: bigint): boolean {
    if (world !== this.#world || ![...this.#target.options].some(option => option.value === type)) return false;
    const changed = this.#target.value !== type;
    const entityChanged = entity !== undefined && this.#entity.value !== entity.toString();
    if (entity !== undefined) this.#draft.select(entity);
    if (changed) { this.#target.value = type; this.#discover(); }
    else if (entityChanged) { this.#reset(); this.#controls(); }
    return true;
  }
  entities(ids: readonly bigint[]): void {
    const list = node("event-entities"); list.replaceChildren();
    for (const id of ids) { const option = document.createElement("option"); option.value = id.toString(); list.append(option); }
    this.#draft.suggest(ids[0]); this.#controls();
  }
  schemas(): void {
    const previous = this.#target.value; this.#target.replaceChildren();
    for (const d of this.#world?.schemas.packages.flatMap(p => p.declarations) ?? []) {
      if (d.kind !== "service" && d.kind !== "behaviour") continue;
      const option = document.createElement("option"); option.value = d.id; option.textContent = `${d.kind} ${d.id}`; this.#target.append(option);
    }
    if ([...this.#target.options].some(o => o.value === previous)) this.#target.value = previous;
    if (previous && previous === this.#target.value) { this.#controls(); return; }
    this.#discover();
  }
  #discover(): void {
    this.#reset(); this.#events = new Map(); this.#event.replaceChildren(); let failure: unknown;
    try { if (this.#world && this.#target.value) this.#events = reflectedEvents(this.#world, this.#target.value); }
    catch (error) { failure = error; }
    for (const name of this.#events.keys()) { const option = document.createElement("option"); option.value = name; option.textContent = name; this.#event.append(option); }
    this.#select(); if (failure) this.#say(String(failure), "error");
  }
  #select(): void {
    this.#reset(); const event = this.#events.get(this.#event.value);
    node("event-origin").textContent = event ? `Declared on ${event.origin} · concrete fingerprint ${this.#world!.schemas.fingerprint(this.#target.value)}` : "No application events on this target.";
    node("event-signature").textContent = event ? JSON.stringify(event.member, null, 2) : ""; this.#controls();
  }
  #entityId(): bigint {
    const text = this.#entity.value;
    if (!/^[1-9][0-9]{0,19}$/.test(text) || BigInt(text) >= 1n << 64n) throw new ValueError("Behaviour entity ID must be a positive 64-bit decimal integer."); return BigInt(text);
  }
  #controls(): void {
    const connected = !!this.#world, behaviour = connected && !!this.#target.value && this.#world!.schemas.declaration(this.#target.value).kind === "behaviour";
    let valid = true; if (behaviour) { try { this.#entityId(); } catch { valid = false; } }
    this.#target.disabled = !connected; this.#event.disabled = !connected || !this.#events.size; this.#entity.disabled = !behaviour;
    node<HTMLButtonElement>("event-subscribe").disabled = !connected || !valid || !this.#events.has(this.#event.value) || this.#opening || !!this.#feed;
    node<HTMLButtonElement>("event-stop").disabled = !this.#opening && !this.#feed;
    node<HTMLButtonElement>("event-clear").disabled = !connected;
  }
  async #subscribe(): Promise<void> {
    this.#reset(); const world = this.#world, event = this.#events.get(this.#event.value), concrete = this.#target.value;
    if (!world || !event) return;
    const generation = this.#generation, valid = (): boolean => generation === this.#generation && world === this.#world;
    this.#opening = true; this.#controls(); this.#say("Opening live subscription…");
    try {
      const entity = world.schemas.declaration(concrete).kind === "behaviour" ? world.entity(this.#entityId()) : undefined;
      const source = world.callable(concrete, entity).event(event.member.name, event.origin);
      node("event-source").textContent = `World ${world.scope.world} · ${concrete}${entity ? ` · entity ${entity.id}` : ""} · ${event.origin} / ${event.member.name}`;
      const feed = await this.#open(valid, () => source.subscribe()); if (!feed || !valid()) return;
      this.#opening = false; this.#feed = feed; this.#controls(); this.#say("Watching live application events. No history or replay.");
      for await (const item of feed) {
        if (!valid()) break;
        let text: string, size: number;
        try { text = formatValue(world, event.member.payload, item.payload); size = new TextEncoder().encode(text).length; if (size > MAX_TEXT) throw new ValueError("Payload exceeds the 256 KiB display limit."); }
        catch (error) { throw new ValueError(`Event ${item.sequence} received but cannot be displayed: ${error instanceof Error ? error.message : String(error)} Subscription stopped; subsequent events are not retained.`); }
        const row = document.createElement("article"), title = document.createElement("h3"), payload = document.createElement("pre");
        row.dataset.sequence = item.sequence.toString(); title.textContent = `Event ${item.sequence}`; payload.textContent = text; row.append(title, payload);
        const log = node("event-log"); log.append(row); this.#sizes.push(size); this.#text += size;
        while (this.#sizes.length > MAX_ROWS || this.#text > MAX_TEXT) { this.#text -= this.#sizes.shift()!; log.firstElementChild?.remove(); this.#evicted++; }
        this.#count();
      }
      if (valid()) this.#say("Subscription ended. Subscribe explicitly for new events; no replay.");
    } catch (error) {
      if (!valid()) return;
      this.#say(error instanceof ObservationEnded && error.code === "event_gap" ? `Event gap: ${error.cause}. Missed events cannot be recovered. Subscribe explicitly for new events; no replay.` : error instanceof RemoteError ? `Framework error (${error.code}): ${error.message}` : error instanceof Error ? error.message : String(error), "error");
    } finally { if (valid()) this.#stop(); }
  }
}
