import type { BrowseKey, BrowseKind, BrowsePage, BrowseSubscription, Entity, World } from "@framework/world-sdk";

// World changes retire several pages together. Serialize their cancellation fences
// to leave capacity for component, relationship and event subscription controls.
let retirement: Promise<unknown> = Promise.resolve();
function retire(feed: BrowseSubscription): Promise<boolean> {
  const result = retirement.then(() => feed.close());
  retirement = result.catch(() => {});
  return result;
}

/** Hold only one live page per list; retire old subscriptions before opening another. */
export class BrowsePager {
  #world: World | undefined;
  #kind: BrowseKind;
  #entity: Entity | undefined;
  #anchor: BrowseKey | undefined;
  #history: (BrowseKey | undefined)[] = [];
  #page: BrowsePage | null = null;
  #feed: BrowseSubscription | undefined;
  #generation = 0;
  #tail: Promise<void> = Promise.resolve();
  #loading = false;
  #previous: HTMLButtonElement;
  #next: HTMLButtonElement;
  #first: HTMLButtonElement;
  #count: HTMLElement;
  constructor(list: HTMLElement, kind: BrowseKind, private input: HTMLInputElement | undefined,
    private show: (page: BrowsePage | null) => void, private failed: (error: unknown) => void) {
    this.#kind = kind;
    const controls = document.createElement("div"); controls.className = "list-pagination";
    const button = (label: string, text: string, action: () => void): HTMLButtonElement => {
      const element = document.createElement("button"); element.type = "button"; element.textContent = text; element.setAttribute("aria-label", label); element.onclick = action; return element;
    };
    this.#first = button("First page", "«", () => { this.#anchor = undefined; this.#history = []; void this.#load(true); });
    this.#previous = button("Previous page", "‹", () => { this.#anchor = this.#history.pop(); void this.#load(true); });
    this.#next = button("Next page", "›", () => {
      if (!this.#page?.next) return;
      this.#history.push(this.#anchor); if (this.#history.length > 256) this.#history.shift();
      this.#anchor = this.#page.next; void this.#load(true);
    });
    this.#count = document.createElement("span"); this.#count.setAttribute("role", "status");
    controls.append(this.#first, this.#previous, this.#count, this.#next); list.after(controls);
    if (input) {
      input.maxLength = 256;
      input.oninput = () => { this.#anchor = undefined; this.#history = []; void this.#load(true); };
    }
    this.#controls();
  }
  bind(world: World | undefined, entity?: Entity): Promise<void> {
    this.#world = world; this.#entity = entity; this.#anchor = undefined; this.#history = [];
    if (this.input) this.input.value = "";
    return this.#load(true);
  }
  refresh(): Promise<void> { return this.#load(false); }
  get page(): BrowsePage | null { return this.#page; }
  #controls(): void {
    const ready = !!this.#world && !this.#loading;
    this.#first.disabled = !ready || this.#anchor === undefined;
    this.#previous.disabled = !ready || !this.#history.length;
    this.#next.disabled = !ready || !this.#page?.next;
    this.#count.textContent = this.#loading ? "Loading…" : this.#page ? `${this.#page.rows.length} results${this.#page.next ? " · more" : ""}` : "";
  }
  #apply(page: BrowsePage | null): void { this.#page = page; this.show(page); this.#controls(); }
  #load(clear: boolean): Promise<void> {
    const generation = ++this.#generation, world = this.#world, entity = this.#entity, after = this.#anchor;
    const search = this.input?.value.trim() ?? "";
    const valid = (): boolean => generation === this.#generation && world === this.#world;
    this.#loading = !!world;
    if (clear) this.#apply(null); else this.#controls();
    const job = this.#tail.then(async () => {
      const previous = this.#feed; this.#feed = undefined;
      if (previous) await retire(previous);
      if (!valid() || !world) return;
      if (new TextEncoder().encode(search).length > 256) {
        this.#loading = false; this.#controls(); this.#count.textContent = "Search exceeds 256 bytes."; return;
      }
      const feed = await world.subscribeBrowse({ kind: this.#kind, ...(entity ? { entity } : {}), ...(after ? { after } : {}), search });
      if (!valid()) { await retire(feed); return; }
      this.#feed = feed; this.#loading = false; this.#apply(feed.current);
      void this.#consume(feed, valid);
    });
    this.#tail = job.catch(error => { if (valid() && world) { this.#loading = false; this.#apply(null); this.failed(error); } });
    return this.#tail;
  }
  async #consume(feed: BrowseSubscription, valid: () => boolean): Promise<void> {
    try {
      for await (const change of feed) { if (!valid()) break; this.#apply(change.snapshot); }
      if (valid()) throw new Error("Live page observation ended. Reconnect for fresh state.");
    } catch (error) { if (valid()) { this.#apply(null); this.failed(error); } }
  }
}
