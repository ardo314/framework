/** Keep browser list rendering bounded even when the SDK retains a live snapshot. */
export class PagedList<T> {
  #items: readonly T[] = [];
  #page = 0;
  #previous: HTMLButtonElement;
  #next: HTMLButtonElement;
  #count: HTMLElement;
  constructor(private input: HTMLInputElement, private list: HTMLElement, private match: (item: T, filter: string) => boolean, private row: (item: T) => HTMLElement, private empty = "No matches.") {
    const controls = document.createElement("div"); controls.className = "list-pagination";
    this.#count = document.createElement("span"); this.#count.setAttribute("role", "status");
    this.#previous = document.createElement("button"); this.#previous.textContent = "‹"; this.#previous.setAttribute("aria-label", "Previous page");
    this.#next = document.createElement("button"); this.#next.textContent = "›"; this.#next.setAttribute("aria-label", "Next page");
    this.#previous.onclick = () => { this.#page--; this.render(); }; this.#next.onclick = () => { this.#page++; this.render(); };
    controls.append(this.#previous, this.#count, this.#next); list.after(controls);
    input.oninput = () => { this.#page = 0; this.render(); };
    this.render();
  }
  set(items: readonly T[]): void { this.#items = items; this.render(); }
  reset(): void { this.#page = 0; this.input.value = ""; this.set([]); }
  render(): void {
    const size = 100, filter = this.input.value.trim().toLowerCase();
    const matches = this.#items.filter(item => this.match(item, filter));
    const pages = Math.ceil(matches.length / size); this.#page = Math.max(0, Math.min(this.#page, pages - 1));
    const start = this.#page * size, end = Math.min(start + size, matches.length);
    this.list.replaceChildren(...matches.slice(start, end).map(this.row));
    if (!matches.length) this.list.textContent = this.empty;
    this.#count.textContent = matches.length ? `${start + 1}–${end} of ${matches.length}` : "0 results";
    this.#previous.disabled = this.#page === 0; this.#next.disabled = this.#page + 1 >= pages;
  }
}
