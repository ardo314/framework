import { Availability } from "@framework/world-sdk";
import type { BrowseRow, Declaration, World } from "@framework/world-sdk";
import { PagedList } from "./paged-list.js";
import { BrowsePager } from "./browse-pager.js";

export const DEFINITION_DRAG = "application/x-framework-definition";
export type DefinitionKind = "component" | "behaviour" | "service" | "system";
export interface DefinitionDrag { world: World; id: string; kind: DefinitionKind; }
function element<T extends HTMLElement>(id: string): T { return document.getElementById(id) as T; }
function isDefinition(kind: Declaration["kind"]): kind is DefinitionKind { return kind === "component" || kind === "behaviour" || kind === "service" || kind === "system"; }

/** A shared context menu with mouse and keyboard entry points. */
export function contextActions(row: HTMLElement, actions: readonly { label: string; run: () => void; disabled?: boolean }[]): void {
  const menu = document.createElement("div"); menu.className = "row-menu"; menu.hidden = true;
  const trigger = document.createElement("button"); trigger.type = "button"; trigger.className = "row-menu-trigger"; trigger.textContent = "⋮"; trigger.setAttribute("aria-label", "Actions"); trigger.setAttribute("aria-expanded", "false");
  for (const action of actions) {
    const item = document.createElement("button"); item.textContent = action.label; item.disabled = action.disabled ?? false;
    item.onclick = () => { close(); action.run(); }; menu.append(item);
  }
  function close(): void { menu.hidden = true; trigger.setAttribute("aria-expanded", "false"); }
  function open(): void { menu.hidden = false; trigger.setAttribute("aria-expanded", "true"); menu.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus(); }
  trigger.onclick = () => { if (menu.hidden) open(); else close(); };
  row.oncontextmenu = event => { event.preventDefault(); open(); };
  row.addEventListener("focusout", event => { if (!row.contains(event.relatedTarget as Node | null)) close(); });
  row.onkeydown = event => { if (event.key === "Escape") { close(); trigger.focus(); } };
  row.append(trigger, menu);
}
function labelRow(label: string, detail?: string): HTMLDivElement {
  const row = document.createElement("div"); row.className = "catalog-row";
  const text = document.createElement("div"); text.className = "catalog-label"; text.textContent = label;
  if (detail) { const subtitle = document.createElement("small"); subtitle.textContent = detail; text.append(subtitle); }
  row.append(text); return row;
}
export class CatalogPanel {
  #world: World | undefined;
  #selectedSchema: string | undefined;
  #drag: DefinitionDrag | undefined;
  #services: BrowsePager;
  #systems: BrowsePager;
  #definitions: PagedList<Declaration>;
  #kind = element<HTMLSelectElement>("definition-kind");
  constructor(private openSchemaWindow: () => void, private openPackageSource: (id: string) => void,
    private callableActions: (world: World, type: string) => readonly { label: string; run: () => void; disabled?: boolean }[], failed: (error: unknown) => void) {
    const instanceRow = (instance: BrowseRow, service: boolean): HTMLElement => {
      const row = labelRow(instance.typeId, instance.status === Availability.Available ? "Available" : "Unavailable");
      const world = this.#world;
      contextActions(row, [{ label: "Inspect Schema", run: () => this.inspect(instance.typeId) }, ...(world && service ? this.callableActions(world, instance.typeId) : [])]); return row;
    };
    const systems = element("system-list"), services = element("service-list");
    this.#systems = new BrowsePager(systems, "system", element("system-filter"), page => {
      systems.replaceChildren(...(page?.rows.map(row => instanceRow(row, false)) ?? [])); if (!systems.childElementCount) systems.textContent = "No matching systems.";
    }, failed);
    this.#services = new BrowsePager(services, "service", element("service-filter"), page => {
      services.replaceChildren(...(page?.rows.map(row => instanceRow(row, true)) ?? [])); if (!services.childElementCount) services.textContent = "No matching services.";
    }, failed);
    this.#definitions = new PagedList(element("definition-filter"), element("definition-list"), (definition, filter) =>
      (this.#kind.value === "all" || this.#kind.value === definition.kind) && definition.id.toLowerCase().includes(filter), definition => this.#definitionRow(definition), "No matching definitions.");
    this.#kind.onchange = () => this.#definitions.render();
  }
  async bind(world: World | undefined): Promise<void> {
    this.#world = world; this.#selectedSchema = undefined; this.#drag = undefined;
    this.#definitions.reset(); this.#kind.value = "all";
    this.schemas(); this.#showSchema();
    await Promise.all([this.#systems.bind(world), this.#services.bind(world)]);
  }
  schemas(): void {
    this.#definitions.set(this.#world?.schemas.packages.flatMap(p => p.declarations).filter(d => isDefinition(d.kind)) ?? []);
    this.#showSchema();
  }
  async refresh(): Promise<void> { await Promise.all([this.#systems.refresh(), this.#services.refresh()]); }
  inspect(id: string): void { if (!this.#world) return; this.#selectedSchema = id; this.#showSchema(); this.openSchemaWindow(); }
  dragged(event: DragEvent): DefinitionDrag | undefined {
    const dragged = this.#drag;
    if (!dragged || dragged.world !== this.#world || !event.dataTransfer?.types.includes(DEFINITION_DRAG)) return undefined;
    return dragged;
  }
  #definitionRow(definition: Declaration): HTMLElement {
    const row = labelRow(definition.name, `${definition.kind} · ${definition.id}`);
    row.draggable = true;
    row.ondragstart = event => {
      if (!this.#world || !event.dataTransfer || !isDefinition(definition.kind)) return;
      this.#drag = { world: this.#world, id: definition.id, kind: definition.kind };
      event.dataTransfer.setData(DEFINITION_DRAG, definition.id); event.dataTransfer.effectAllowed = "copy";
    };
    row.ondragend = () => { this.#drag = undefined; };
    row.ondblclick = () => this.inspect(definition.id);
    contextActions(row, [{ label: "Inspect Schema", run: () => this.inspect(definition.id) }]); return row;
  }
  #showSchema(): void {
    const world = this.#world, id = this.#selectedSchema;
    const title = element("schema-title"), identity = element("schema-identity"), fingerprint = element("schema-fingerprint"), contracts = element("schema-contracts"), details = element("schema-details");
    contracts.replaceChildren(); title.textContent = "Select a definition"; identity.textContent = fingerprint.textContent = details.textContent = "";
    if (!world || !id) return;
    const declaration = world.schemas.declaration(id);
    const source = document.createElement("button"); source.textContent = "View package source"; source.onclick = () => this.openPackageSource(id.slice(0, id.lastIndexOf("/"))); contracts.append(source);
    title.textContent = declaration.name; identity.textContent = `${declaration.kind} · ${id}`; fingerprint.textContent = world.schemas.fingerprint(id);
    const seen = new Set<string>();
    const inherited = (ids: readonly string[]): void => {
      for (const contract of ids) {
        if (seen.has(contract)) continue; seen.add(contract);
        const parent = world.schemas.declaration(contract), button = document.createElement("button"); button.textContent = contract; button.onclick = () => this.inspect(contract); contracts.append(button);
        inherited(parent.implements);
      }
    };
    inherited(declaration.implements);
    const reflected = { members: declaration.members, inherited: [...seen].map(contract => ({ id: contract, members: world.schemas.declaration(contract).members })) };
    // Reflection contains exact declaration IDs for named values and typed references.
    const references = new Set<string>();
    const todo: unknown[] = [reflected];
    while (todo.length) {
      const value = todo.pop();
      if (!value || typeof value !== "object") continue;
      const item = value as Record<string, unknown>;
      if ((item.kind === "named" || item.kind === "behaviour-ref" || item.kind === "service-ref") && typeof item.value === "string") references.add(item.value);
      else todo.push(...Object.values(item));
    }
    const sourceText = JSON.stringify(reflected, null, 2);
    let offset = 0;
    for (const match of sourceText.matchAll(/"(?:[^"\\]|\\.)*"/g)) {
      const target = match[0].slice(1, -1);
      if (!references.has(target)) continue;
      const link = document.createElement("button"); link.type = "button"; link.className = "schema-reference"; link.textContent = match[0]; link.onclick = () => { if (this.#world === world) this.inspect(target); };
      details.append(document.createTextNode(sourceText.slice(offset, match.index)), link);
      offset = match.index + match[0].length;
    }
    details.append(document.createTextNode(sourceText.slice(offset)));
  }
}
