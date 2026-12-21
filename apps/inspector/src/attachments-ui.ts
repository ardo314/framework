import { Availability } from "@framework/world-sdk";
import type { BrowseRow, Declaration, World } from "@framework/world-sdk";
import { contextActions } from "./catalog-ui.js";
import { BrowsePager } from "./browse-pager.js";

function el<T extends HTMLElement>(id: string): T { return document.getElementById(id) as T; }
type Kind = "component" | "behaviour";
interface Actions {
  inspect(type: string): void;
  editComponent(type: string): void;
  removeComponent(type: string): Promise<void>;
  mutateBehaviour(type: string, remove: boolean): Promise<void>;
  callableActions(world: World, type: string, entity?: bigint): readonly { label: string; run: () => void; disabled?: boolean }[];
  missing(entity: bigint): void;
  failed(error: unknown): void;
}
/** One live metadata page per attachment kind, with no component payload reads. */
export class AttachmentsPanel {
  #world: World | undefined;
  #entity: bigint | undefined;
  #write = false;
  #componentPages: BrowsePager;
  #behaviourPages: BrowsePager;
  #components: string[] = [];
  #instances: readonly BrowseRow[] = [];
  #declarations: Declaration[] = [];
  #loaded = false;
  #loading = false;
  #activeComponent: string | undefined;
  #expanded = true;
  constructor(private actions: Actions) {
    this.#componentPages = new BrowsePager(el("attached-components"), "component", undefined, page => {
      this.#components = page?.rows.map(row => row.typeId) ?? []; this.#loaded = !!page; this.#loading = page === null && this.#entity !== undefined;
      if (page && !page.exists && this.#entity !== undefined) { this.actions.missing(this.#entity); return; }
      if (page) el("attachment-status").textContent = "Component attachments refreshed.";
      this.#render();
    }, actions.failed);
    this.#behaviourPages = new BrowsePager(el("attached-behaviours"), "behaviour", undefined, page => {
      this.#instances = page?.rows ?? []; this.#renderBehaviours(); this.#picker("behaviour");
    }, actions.failed);
    el("attachments-refresh").onclick = () => { void this.refresh(); };
    for (const kind of ["component", "behaviour"] as const) {
      el(`add-${kind}-search`).oninput = () => this.#picker(kind);
      el(`add-${kind}-type`).onchange = () => this.#pickerControls(kind);
    }
    el("add-component").onclick = () => { const type = el<HTMLSelectElement>("add-component-type").value; if (type && this.#write && this.#entity !== undefined) { this.actions.editComponent(type); el<HTMLDetailsElement>("component-picker").open = false; } };
    el("add-behaviour").onclick = () => { const type = el<HTMLSelectElement>("add-behaviour-type").value; if (type && this.#write && this.#entity !== undefined) { void this.actions.mutateBehaviour(type, false); el<HTMLDetailsElement>("behaviour-picker").open = false; } };
    this.#render();
  }
  bind(world: World | undefined, write: boolean): void {
    this.#world = world; this.#write = write; this.#instances = []; this.#declarations = world?.schemas.packages.flatMap(p => p.declarations) ?? [];
    this.select(undefined);
  }
  select(id: bigint | undefined): void {
    if (this.#entity === id && id !== undefined) return;
    this.#entity = id; this.#components = []; this.#loaded = false; this.#loading = false; this.#activeComponent = undefined; this.#expanded = true;
    el("attachment-status").textContent = "";
    for (const kind of ["component", "behaviour"] as const) { el<HTMLInputElement>(`add-${kind}-search`).value = ""; el<HTMLDetailsElement>(`${kind}-picker`).open = false; }
    this.#render(); const entity = id === undefined ? undefined : this.#world?.entity(id);
    void this.#componentPages.bind(entity ? this.#world : undefined, entity);
    void this.#behaviourPages.bind(entity ? this.#world : undefined, entity);
  }
  showComponent(type: string): void { this.#activeComponent = type; this.#expanded = true; this.#placeEditor(); }
  #placeEditor(): void {
    const active = this.#activeComponent, editor = el("component-editor");
    let destination = el("component-editor-home");
    for (const section of el("attached-components").querySelectorAll<HTMLElement>(".component-section")) {
      const selected = section.dataset.component === active;
      section.querySelector(".attachment-label")?.setAttribute("aria-expanded", String(selected && this.#expanded));
      if (selected) destination = section;
    }
    if (editor.parentElement !== destination) destination.append(editor);
    editor.hidden = !this.#expanded && destination !== el("component-editor-home");
  }
  schemas(): void { this.#declarations = this.#world?.schemas.packages.flatMap(p => p.declarations) ?? []; this.#picker("component"); this.#picker("behaviour"); }
  async refresh(): Promise<void> {
    if (!this.#world || this.#entity === undefined) return;
    this.#loading = true; this.#render();
    await Promise.all([this.#componentPages.refresh(), this.#behaviourPages.refresh()]);
  }
  #render(): void {
    const list = el("attached-components"), selected = this.#entity !== undefined;
    const existing = [...list.querySelectorAll<HTMLElement>(".component-section")].map(section => section.dataset.component);
    if (existing.length !== this.#components.length || existing.some((type, index) => type !== this.#components[index])) {
      el("component-editor-home").append(el("component-editor")); list.replaceChildren();
      for (const type of this.#components) {
        const section = document.createElement("div"), row = document.createElement("div"); section.className = "component-section"; section.dataset.component = type; row.className = "catalog-row"; row.dataset.type = type;
        const edit = document.createElement("button"); edit.className = "attachment-label"; edit.textContent = type; edit.onclick = () => {
          if (this.#activeComponent === type && this.#expanded) { this.#expanded = false; this.#placeEditor(); }
          else this.actions.editComponent(type);
        }; row.append(edit);
        contextActions(row, [{ label: "Inspect Schema", run: () => this.actions.inspect(type) }, { label: "Remove", disabled: !this.#write, run: () => { void this.actions.removeComponent(type); } }]); section.append(row); list.append(section);
      }
    }
    if (!list.childElementCount) list.textContent = !selected ? "Select an entity." : this.#loading ? "Loading components..." : this.#loaded ? "No attached components." : "Component attachments unavailable.";
    el<HTMLButtonElement>("attachments-refresh").disabled = !selected || this.#loading;
    if (!selected) el("attachment-status").textContent = "";
    this.#placeEditor(); this.#renderBehaviours(); this.#picker("component"); this.#picker("behaviour");
  }
  #renderBehaviours(): void {
    const list = el("attached-behaviours"); list.replaceChildren();
    if (this.#entity !== undefined) for (const instance of this.#instances) {
      const type = instance.typeId, row = document.createElement("div"), label = document.createElement("div"); row.className = "catalog-row"; row.dataset.type = type; label.className = "catalog-label";
      label.textContent = `${type} (${instance.status === Availability.Available ? "Available" : "Unavailable"})`; row.append(label);
      contextActions(row, [{ label: "Inspect Schema", run: () => this.actions.inspect(type) }, ...this.actions.callableActions(this.#world!, type, instance.id), { label: "Remove", disabled: !this.#write, run: () => { void this.actions.mutateBehaviour(type, true); } }]); list.append(row);
    }
    if (!list.childElementCount) list.textContent = this.#entity === undefined ? "Select an entity." : "No attached behaviours.";
  }
  #picker(kind: Kind): void {
    const select = el<HTMLSelectElement>(`add-${kind}-type`), previous = select.value;
    const query = el<HTMLInputElement>(`add-${kind}-search`).value.trim().toLowerCase();
    const attached = kind === "component" ? this.#components : this.#instances.map(i => i.typeId);
    select.replaceChildren();
    for (const d of this.#declarations.filter(d => d.kind === kind && d.id.toLowerCase().includes(query) && !attached.includes(d.id))) { const option = document.createElement("option"); option.value = d.id; option.textContent = d.id; select.append(option); }
    if ([...select.options].some(o => o.value === previous)) select.value = previous;
    this.#pickerControls(kind);
  }
  #pickerControls(kind: Kind): void {
    const select = el<HTMLSelectElement>(`add-${kind}-type`), disabled = !this.#write || this.#entity === undefined;
    select.disabled = disabled; el<HTMLInputElement>(`add-${kind}-search`).disabled = disabled; el<HTMLButtonElement>(`add-${kind}`).disabled = disabled || !select.value;
  }
}
