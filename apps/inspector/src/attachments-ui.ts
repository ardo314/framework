import { Availability, Presence } from "@framework/world-sdk";
import type { BehaviourInstance, Declaration, Instances, World } from "@framework/world-sdk";
import { contextActions } from "./catalog-ui.js";

function el<T extends HTMLElement>(id: string): T { return document.getElementById(id) as T; }
type Kind = "component" | "behaviour";
interface Actions {
  inspect(type: string): void;
  editComponent(type: string): void;
  removeComponent(type: string): Promise<void>;
  mutateBehaviour(type: string, remove: boolean): Promise<void>;
  callableActions(world: World, type: string, entity?: bigint): readonly { label: string; run: () => void; disabled?: boolean }[];
}
/** Entity metadata uses bounded, presence-only queries. Behaviour instances are live. */
export class AttachmentsPanel {
  #world: World | undefined;
  #entity: bigint | undefined;
  #write = false;
  #request: AbortController | undefined;
  #components: string[] = [];
  #instances: readonly BehaviourInstance[] = [];
  #declarations: Declaration[] = [];
  #loaded = false;
  #loading = false;
  #activeComponent: string | undefined;
  #expanded = true;
  constructor(private actions: Actions) {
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
    this.#request?.abort(); this.#request = undefined; this.#entity = id; this.#components = []; this.#loaded = false; this.#loading = false; this.#activeComponent = undefined; this.#expanded = true;
    el("attachment-status").textContent = "";
    for (const kind of ["component", "behaviour"] as const) { el<HTMLInputElement>(`add-${kind}-search`).value = ""; el<HTMLDetailsElement>(`${kind}-picker`).open = false; }
    this.#render(); if (id !== undefined) void this.refresh();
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
  schemas(): void { this.#declarations = this.#world?.schemas.packages.flatMap(p => p.declarations) ?? []; if (this.#entity !== undefined) void this.refresh(); }
  instances(snapshot: Instances | null): void {
    if (!snapshot || snapshot.scope !== this.#world?.scope) return;
    this.#instances = snapshot.behaviours; this.#renderBehaviours(); this.#picker("behaviour");
  }
  async refresh(): Promise<void> {
    const world = this.#world, id = this.#entity;
    if (!world || id === undefined) return;
    this.#request?.abort(); const request = new AbortController(); this.#request = request; this.#loading = true;
    this.#render(); const found: string[] = [], types = this.#declarations.filter(d => d.kind === "component");
    try {
      const entity = world.entity(id);
      for (let offset = 0; offset < types.length; offset += 4) {
        const batch = types.slice(offset, offset + 4);
        const matches = await Promise.all(batch.map(d => world.query({ filter: { entities: [entity], all: [Presence.component(d.id)] } }, { signal: request.signal })));
        if (request.signal.aborted) return;
        batch.forEach((d, index) => { if (matches[index]!.rows.length) found.push(d.id); });
      }
      if (request.signal.aborted) return;
      this.#components = found; this.#loaded = true; el("attachment-status").textContent = "Component attachments refreshed.";
    } catch (error) { if (!request.signal.aborted) el("attachment-status").textContent = `Unable to read component attachments: ${error instanceof Error ? error.message : String(error)}`; }
    finally { if (!request.signal.aborted) { this.#loading = false; this.#render(); } }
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
    if (this.#entity !== undefined) for (const instance of this.#instances.filter(item => item.address.entity.id === this.#entity)) {
      const type = instance.address.typeId, row = document.createElement("div"), label = document.createElement("div"); row.className = "catalog-row"; row.dataset.type = type; label.className = "catalog-label";
      label.textContent = `${type} (${instance.availability === Availability.Available ? "Available" : "Unavailable"})`; row.append(label);
      contextActions(row, [{ label: "Inspect Schema", run: () => this.actions.inspect(type) }, ...this.actions.callableActions(this.#world!, type, instance.address.entity.id), { label: "Remove", disabled: !this.#write, run: () => { void this.actions.mutateBehaviour(type, true); } }]); list.append(row);
    }
    if (!list.childElementCount) list.textContent = this.#entity === undefined ? "Select an entity." : "No attached behaviours.";
  }
  #picker(kind: Kind): void {
    const select = el<HTMLSelectElement>(`add-${kind}-type`), previous = select.value;
    const query = el<HTMLInputElement>(`add-${kind}-search`).value.trim().toLowerCase();
    const attached = kind === "component" ? this.#components : this.#instances.filter(i => i.address.entity.id === this.#entity).map(i => i.address.typeId);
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
