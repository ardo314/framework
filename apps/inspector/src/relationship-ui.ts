/** Direct neighbourhoods are public structural queries, not a separate graph API. */
import { RemoteError, ValueError } from "@framework/world-sdk";
import type { QuerySubscription, World } from "@framework/world-sdk";
import { EntityDraft } from "./entity-draft.js";

type Feed = { close(): Promise<boolean> };
type Open = <T extends Feed>(valid: () => boolean, open: () => Promise<T>) => Promise<T | undefined>;
function node<T extends HTMLElement>(id: string): T {
  const found = document.getElementById(id); if (!found) throw new Error(`Missing relationship UI: ${id}`); return found as T;
}
function id(text: string): bigint {
  if (!/^[1-9][0-9]{0,19}$/.test(text) || BigInt(text) > (1n << 64n) - 1n) throw new ValueError("Entity IDs must be positive 64-bit decimal integers.");
  return BigInt(text);
}
function validId(text: string): boolean { try { id(text); return true; } catch { return false; } }
export class RelationshipPanel {
  #world: World | undefined;
  #epoch = 0; #generation = 0; #canWrite = false; #busy = false;
  #feed: QuerySubscription<readonly []> | undefined;
  #open: Open; #lost: (error: unknown) => void;
  #type = node<HTMLSelectElement>("relationship-type");
  #anchor = node<HTMLInputElement>("relationship-anchor");
  #anchorDraft = new EntityDraft(this.#anchor);
  #direction = node<HTMLSelectElement>("relationship-direction");
  #neighbour = node<HTMLInputElement>("relationship-neighbour");
  constructor(open: Open, lost: (error: unknown) => void) {
    this.#open = open; this.#lost = lost;
    this.#type.onchange = this.#direction.onchange = this.#anchor.onchange = () => { void this.#watch(); };
    this.#anchor.oninput = () => { this.#stop(); this.#say("Browse to observe this anchor."); this.#controls(); };
    this.#neighbour.oninput = () => this.#controls();
    node("relationship-browse").onclick = () => { void this.#watch(); };
    node("relationship-add").onclick = () => { void this.#mutate(false, this.#neighbour.value); };
  }
  #say(text: string, error = false): void { node("relationship-status").textContent = text; node("relationship-status").classList.toggle("error", error); }
  #stop(): void {
    this.#generation++; const feed = this.#feed; this.#feed = undefined;
    if (feed) void feed.close().catch(() => {});
    const list = node("relationship-list"); list.replaceChildren();
    for (const key of ["world", "type", "anchor", "direction", "sequence"]) delete list.dataset[key];
    list.dataset.state = "idle"; node("relationship-count").textContent = "";
  }
  bind(world: World | undefined, canWrite: boolean): void {
    this.#epoch++; this.#stop(); this.#world = world; this.#canWrite = canWrite; this.#busy = false;
    this.#anchorDraft.reset(); this.#neighbour.value = ""; this.#direction.value = "outgoing";
    this.#type.replaceChildren(); node("relationship-entities").replaceChildren(); this.#say(""); this.schemas();
  }
  schemas(): void {
    const previous = this.#type.value; this.#type.replaceChildren();
    for (const declaration of this.#world?.schemas.packages.flatMap(p => p.declarations) ?? []) {
      if (declaration.kind !== "relationship") continue;
      const option = document.createElement("option"); option.value = declaration.id; option.textContent = declaration.id; this.#type.append(option);
    }
    if ([...this.#type.options].some(o => o.value === previous)) this.#type.value = previous;
    if (this.#world && !this.#type.value) this.#say("No relationship types installed. Install a schema and refresh.");
    this.#controls(); if (this.#type.value !== previous && this.#anchor.value) void this.#watch();
  }
  entities(ids: readonly bigint[]): void {
    const list = node("relationship-entities"); list.replaceChildren();
    for (const value of ids) { const option = document.createElement("option"); option.value = value.toString(); list.append(option); }
    if (this.#anchorDraft.suggest(ids[0]) && this.#type.value) void this.#watch();
    this.#controls();
  }
  #controls(): void {
    const connected = !!this.#world, writable = connected && this.#canWrite && !this.#busy;
    this.#type.disabled = !connected || !this.#type.options.length || this.#busy;
    this.#anchor.disabled = this.#direction.disabled = !connected || this.#busy;
    this.#neighbour.disabled = !writable;
    node<HTMLButtonElement>("relationship-browse").disabled = !connected || this.#busy || !this.#type.value || !validId(this.#anchor.value);
    node<HTMLButtonElement>("relationship-add").disabled = !writable || !this.#type.value || !validId(this.#anchor.value) || !validId(this.#neighbour.value);
    for (const button of node("relationship-list").querySelectorAll<HTMLButtonElement>("button")) button.disabled = !writable;
  }
  async #watch(): Promise<boolean> {
    this.#stop(); const world = this.#world, epoch = this.#epoch, generation = this.#generation;
    if (!world || !this.#type.value || !this.#anchor.value) { this.#controls(); return false; }
    const valid = (): boolean => epoch === this.#epoch && generation === this.#generation;
    try {
      const anchor = id(this.#anchor.value), typeId = this.#type.value, outgoing = this.#direction.value === "outgoing";
      Object.assign(node("relationship-list").dataset, { world: world.scope.world.toString(), type: typeId, anchor: anchor.toString(), direction: outgoing ? "outgoing" : "incoming", state: "loading" });
      this.#say("Loading direct neighbours…");
      // Start from neighbours and follow the reverse direction to the fixed anchor.
      const feed = await this.#open(valid, () => world.subscribeQuery({ related: [{ path: [{ typeId, incoming: outgoing }], target: { entities: [world.entity(anchor)] } }] }));
      if (!valid() || !feed) { if (feed) void feed.close().catch(() => {}); return false; }
      this.#feed = feed;
      const render = (): void => {
        const rows = feed.current?.rows ?? [], list = node("relationship-list"); list.replaceChildren();
        list.dataset.state = "live"; list.dataset.sequence = feed.sequence.toString();
        node("relationship-count").textContent = `${rows.length} direct relationship(s) · live`;
        for (const row of rows) {
          const neighbour = row.entity.id, source = outgoing ? anchor : neighbour, target = outgoing ? neighbour : anchor;
          const item = document.createElement("div"), text = document.createElement("span"), remove = document.createElement("button");
          item.dataset.source = source.toString(); item.dataset.target = target.toString(); item.dataset.type = typeId;
          text.textContent = `Entity ${source} → ${typeId} → Entity ${target}`; remove.textContent = "Remove relationship"; remove.className = "danger";
          remove.onclick = () => { if (valid()) void this.#mutate(true, neighbour.toString()); };
          item.append(text, remove); list.append(item);
        }
        if (!rows.length) list.textContent = "No direct relationships for this anchor, type and direction.";
        this.#controls();
      };
      render(); this.#say(this.#canWrite ? "Watching direct neighbours." : "Watching direct neighbours. Read only.");
      void (async () => {
        try { for await (const _change of feed) { if (!valid()) return; render(); } if (valid()) throw new Error("Relationship observation ended. Reconnect for fresh state."); }
        catch (error) { if (valid()) this.#lost(error); }
      })();
      return true;
    } catch (error) { if (valid()) { node("relationship-list").dataset.state = "error"; this.#say(this.#error(error), true); } return false; }
    finally { if (valid()) this.#controls(); }
  }
  #error(error: unknown): string { return error instanceof RemoteError ? `Framework error (${error.code}): ${error.message}` : error instanceof Error ? error.message : String(error); }
  async #mutate(remove: boolean, neighbourText: string): Promise<void> {
    const world = this.#world, epoch = this.#epoch, generation = this.#generation;
    if (!world || !this.#canWrite || this.#busy || !this.#type.value) return;
    try {
      const anchor = id(this.#anchor.value), neighbour = id(neighbourText), typeId = this.#type.value, outgoing = this.#direction.value === "outgoing";
      const source = world.entity(outgoing ? anchor : neighbour), target = world.entity(outgoing ? neighbour : anchor);
      if (remove && !window.confirm(`Remove ${typeId}: entity ${source.id} → entity ${target.id} in world ${world.scope.world}? The entities and their components will remain unchanged.`)) return;
      if (epoch !== this.#epoch || generation !== this.#generation) return;
      this.#busy = true; this.#controls();
      const changed = await (remove ? world.removeRelationship(source, typeId, target) : world.addRelationship(source, typeId, target));
      if (epoch !== this.#epoch || generation !== this.#generation) return;
      if (!this.#feed && !await this.#watch()) {
        if (epoch === this.#epoch) this.#say(`Relationship request succeeded, but observation could not start. ${node("relationship-status").textContent}`, true);
        return;
      }
      if (epoch !== this.#epoch) return;
      this.#say(remove ? (changed ? "Relationship removed." : "Relationship already absent.") : (changed ? "Relationship added." : "Relationship already present."));
    } catch (error) { if (epoch === this.#epoch && generation === this.#generation) this.#say(`${this.#error(error)} Input preserved; inspect current state before retrying.`, true); }
    finally { if (epoch === this.#epoch) { this.#busy = false; this.#controls(); } }
  }
}
