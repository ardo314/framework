/** Dock layout owns window placement only. Panels retain their original DOM and state. */
const STORAGE_KEY = "framework.inspector.layout.v1";
const DRAG_TYPE = "application/x-framework-window";
type Axis = "horizontal" | "vertical";
type Edge = "left" | "right" | "top" | "bottom" | "center";
type Tabs = { kind: "tabs"; windows: string[]; active: string };
type Split = { kind: "split"; axis: Axis; ratio: number; first: Layout; second: Layout };
type Layout = Tabs | Split;
export interface EditorWindow { id: string; title: string; }
const tabs = (...windows: string[]): Tabs => ({ kind: "tabs", windows, active: windows[0]! });
function defaultLayout(): Layout {
  return { kind: "split", axis: "horizontal", ratio: 0.23,
    first: { kind: "split", axis: "vertical", ratio: 0.34, first: tabs("worlds"), second: tabs("entities") },
    second: { kind: "split", axis: "horizontal", ratio: 0.40,
      first: { kind: "split", axis: "vertical", ratio: 0.28, first: tabs("systems"),
        second: { kind: "split", axis: "vertical", ratio: 0.39, first: tabs("services"), second: tabs("definitions") } },
      second: tabs("entity-inspector") } };
}
function groups(layout: Layout | null): Tabs[] {
  if (!layout) return [];
  return layout.kind === "tabs" ? [layout] : [...groups(layout.first), ...groups(layout.second)];
}
function remove(layout: Layout, id: string): Layout | null {
  if (layout.kind === "tabs") {
    layout.windows = layout.windows.filter(window => window !== id);
    if (!layout.windows.length) return null;
    if (layout.active === id) layout.active = layout.windows[0]!;
    return layout;
  }
  const first = remove(layout.first, id), second = remove(layout.second, id);
  if (!first || !second) return first ?? second;
  layout.first = first; layout.second = second; return layout;
}
function replace(layout: Layout, target: Tabs, replacement: Layout): Layout {
  if (layout === target) return replacement;
  if (layout.kind === "split") {
    layout.first = replace(layout.first, target, replacement);
    layout.second = replace(layout.second, target, replacement);
  }
  return layout;
}
function restore(value: unknown, registered: Set<string>, seen = new Set<string>(), depth = 0): Layout | null {
  if (depth > registered.size || !value || typeof value !== "object") throw new Error("Invalid layout");
  const node = value as Record<string, unknown>;
  if (node.kind === "tabs" && Array.isArray(node.windows) && node.windows.length && node.windows.length <= registered.size) {
    const windows = node.windows.map((id: unknown) => {
      if (typeof id !== "string" || !registered.has(id) || seen.has(id)) throw new Error("Invalid window");
      seen.add(id); return id;
    });
    if (typeof node.active !== "string" || !windows.includes(node.active)) throw new Error("Invalid active window");
    return { kind: "tabs", windows, active: node.active };
  }
  if (node.kind === "split" && (node.axis === "horizontal" || node.axis === "vertical") && typeof node.ratio === "number" && node.ratio >= 0.1 && node.ratio <= 0.9) {
    const first = restore(node.first, registered, seen, depth + 1), second = restore(node.second, registered, seen, depth + 1);
    if (first && second) return { kind: "split", axis: node.axis, ratio: node.ratio, first, second };
  }
  throw new Error("Invalid layout");
}
function button(text: string, action: () => void, label = text): HTMLButtonElement {
  const result = document.createElement("button"); result.type = "button"; result.textContent = text; result.setAttribute("aria-label", label); result.onclick = action; return result;
}
export class DockWorkspace {
  #layout: Layout | null = defaultLayout();
  #maximized: Tabs | undefined;
  #dragged: string | undefined;
  #panels = new Map<string, { title: string; element: HTMLElement }>();
  #menu = new Map<string, HTMLButtonElement>();
  constructor(private root: HTMLElement, private parking: HTMLElement, menu: HTMLElement, windows: readonly EditorWindow[]) {
    for (const { id, title } of windows) {
      const element = document.getElementById(id);
      if (!element) throw new Error(`Missing window ${id}`);
      this.#panels.set(id, { title, element });
      const item = button(title, () => {
        if (groups(this.#layout).some(group => group.windows.includes(id))) this.#close(id);
        else this.open(id);
      });
      item.dataset.view = id; this.#menu.set(id, item); menu.append(item);
    }
    menu.append(button("Reset layout", () => { this.#layout = defaultLayout(); this.#maximized = undefined; this.#commit(); }));
    try {
      const saved = localStorage.getItem(STORAGE_KEY);
      if (saved !== null) { const parsed: unknown = JSON.parse(saved); this.#layout = parsed === null ? null : restore(parsed, new Set(this.#panels.keys())); }
    } catch { /* Invalid storage or storage disabled: use default. */ }
    this.#render();
  }
  open(id: string): void {
    if (!this.#panels.has(id)) return;
    let target = groups(this.#layout).find(group => group.windows.includes(id));
    if (!target) {
      target = groups(this.#layout).find(group => group.windows.includes("entity-inspector")) ?? groups(this.#layout).at(-1);
      if (target) target.windows.push(id);
      else { target = tabs(id); this.#layout = target; }
    }
    if (target.active === id && (!this.#maximized || this.#maximized === target) && this.#panels.get(id)?.element.isConnected && !this.#panels.get(id)?.element.hidden) return;
    target.active = id;
    if (this.#maximized && this.#maximized !== target) this.#maximized = undefined;
    this.#commit();
  }
  #close(id: string): void {
    if (!this.#layout) return;
    this.#layout = remove(this.#layout, id);
    if (this.#maximized && !groups(this.#layout).includes(this.#maximized)) this.#maximized = undefined;
    this.#commit();
  }
  #save(): void {
    try { localStorage.setItem(STORAGE_KEY, JSON.stringify(this.#layout)); } catch { /* Layout still works for this session. */ }
  }
  #commit(): void { this.#save(); this.#render(); }
  #render(): void {
    for (const { element } of this.#panels.values()) { element.hidden = true; this.parking.append(element); }
    this.root.replaceChildren();
    const shown = this.#maximized ?? this.#layout;
    if (shown) this.root.append(this.#mount(shown));
    else this.root.append(button("Open a window from the Window menu", () => this.open("entities")));
    for (const [id, item] of this.#menu) item.setAttribute("aria-pressed", String(groups(this.#layout).some(group => group.windows.includes(id))));
  }
  #mount(layout: Layout): HTMLElement {
    if (layout.kind === "tabs") return this.#mountTabs(layout);
    const split = document.createElement("div"); split.className = `dock-split ${layout.axis}`;
    const first = this.#mount(layout.first), second = this.#mount(layout.second), bar = document.createElement("div");
    first.classList.add("dock-child"); second.classList.add("dock-child"); bar.className = "dock-divider";
    bar.tabIndex = 0; bar.setAttribute("role", "separator"); bar.setAttribute("aria-orientation", layout.axis === "horizontal" ? "vertical" : "horizontal");
    const resize = (ratio: number): void => {
      layout.ratio = Math.max(0.1, Math.min(0.9, ratio));
      first.style.flex = `${layout.ratio} 1 0`; second.style.flex = `${1 - layout.ratio} 1 0`;
      bar.setAttribute("aria-valuenow", String(Math.round(layout.ratio * 100)));
    };
    resize(layout.ratio); bar.setAttribute("aria-valuemin", "10"); bar.setAttribute("aria-valuemax", "90");
    bar.onpointerdown = event => {
      if (event.button !== 0) return;
      event.preventDefault(); bar.setPointerCapture(event.pointerId);
      const rect = split.getBoundingClientRect();
      bar.onpointermove = move => resize(layout.axis === "horizontal" ? (move.clientX - rect.left) / rect.width : (move.clientY - rect.top) / rect.height);
    };
    bar.onlostpointercapture = () => { bar.onpointermove = null; this.#save(); };
    bar.onkeydown = event => {
      const keys = layout.axis === "horizontal" ? ["ArrowLeft", "ArrowRight"] : ["ArrowUp", "ArrowDown"];
      if (!keys.includes(event.key)) return;
      event.preventDefault(); resize(layout.ratio + (event.key === keys[0] ? -0.05 : 0.05)); this.#save();
    };
    split.append(first, bar, second); return split;
  }
  #mountTabs(group: Tabs): HTMLElement {
    const container = document.createElement("section"); container.className = "dock-group";
    const header = document.createElement("div"); header.className = "dock-header";
    const tabBar = document.createElement("div"); tabBar.className = "dock-tabs";
    for (const id of group.windows) {
      const panel = this.#panels.get(id)!;
      const tab = button(panel.title, () => this.open(id)); tab.dataset.dockTab = id; tab.draggable = true;
      tab.setAttribute("aria-pressed", String(group.active === id));
      tab.ondragstart = event => {
        if (!event.dataTransfer) return;
        this.#dragged = id; event.dataTransfer.setData(DRAG_TYPE, id); event.dataTransfer.effectAllowed = "move";
      };
      tab.ondragend = () => { this.#dragged = undefined; this.root.querySelectorAll("[data-dock-edge]").forEach(element => element.removeAttribute("data-dock-edge")); };
      tabBar.append(tab);
      if (id === group.active) { panel.element.hidden = false; container.append(panel.element); }
    }
    const active = this.#panels.get(group.active)!;
    header.append(tabBar, button(this.#maximized === group ? "↙" : "□", () => { this.#maximized = this.#maximized === group ? undefined : group; this.#render(); }, this.#maximized === group ? "Restore window" : "Maximize window"), button("×", () => this.#close(group.active), `Close ${active.title}`));
    container.prepend(header);
    const edge = (event: DragEvent): Edge => {
      if (header.contains(event.target as Node)) return "center";
      const rect = container.getBoundingClientRect(), x = (event.clientX - rect.left) / rect.width, y = (event.clientY - rect.top) / rect.height;
      const distances: [Edge, number][] = [["left", x], ["right", 1 - x], ["top", y], ["bottom", 1 - y]];
      distances.sort((a, b) => a[1] - b[1]); return distances[0]![1] < 0.23 ? distances[0]![0] : "center";
    };
    container.ondragover = event => {
      if (!this.#dragged || !event.dataTransfer?.types.includes(DRAG_TYPE)) return;
      event.preventDefault(); event.dataTransfer.dropEffect = "move"; container.dataset.dockEdge = edge(event);
    };
    container.ondragleave = event => { if (!container.contains(event.relatedTarget as Node | null)) delete container.dataset.dockEdge; };
    container.ondrop = event => {
      if (!this.#dragged || event.dataTransfer?.getData(DRAG_TYPE) !== this.#dragged) return;
      event.preventDefault(); const id = this.#dragged; this.#dragged = undefined; delete container.dataset.dockEdge;
      this.#move(id, group, edge(event));
    };
    return container;
  }
  #move(id: string, target: Tabs, edge: Edge): void {
    if (!this.#layout || (target.windows.length === 1 && target.windows.includes(id))) return;
    if (target.windows.includes(id) && edge === "center") { this.open(id); return; }
    this.#layout = remove(this.#layout, id); if (!this.#layout) return;
    if (edge === "center") { target.windows.push(id); target.active = id; }
    else {
      const before = edge === "left" || edge === "top", axis = edge === "left" || edge === "right" ? "horizontal" : "vertical", moved = tabs(id);
      this.#layout = replace(this.#layout, target, { kind: "split", axis, ratio: 0.5, first: before ? moved : target, second: before ? target : moved });
    }
    this.#maximized = undefined; this.#commit();
  }
}
