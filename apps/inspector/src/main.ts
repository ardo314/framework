import { Client, Capability, LifecycleAction, RemoteError } from "@framework/world-sdk";
import type { World, ComponentSnapshot, LifecycleStatus } from "@framework/world-sdk";
import { formatComponent, parseComponent, TEXT_LIMIT } from "./values.js";
import { SchemaPanel } from "./schema-ui.js";
import { RelationshipPanel } from "./relationship-ui.js";
import { RuntimePanel } from "./runtime-ui.js";
import { InvocationPanel } from "./invocation-ui.js";
import { EventPanel } from "./event-ui.js";
import { DockWorkspace } from "./dock-workspace.js";
import { CatalogPanel, DEFINITION_DRAG } from "./catalog-ui.js";
import type { DefinitionDrag } from "./catalog-ui.js";
import { AttachmentsPanel } from "./attachments-ui.js";
import { PagedList } from "./paged-list.js";
import { FieldEditor } from "./field-editor.js";

function el<T extends HTMLElement>(id: string): T { const node = document.getElementById(id); if (!node) throw new Error(`Missing UI element: ${id}`); return node as T; }
const endpoint = el<HTMLInputElement>("endpoint"), credential = el<HTMLInputElement>("credential"), readOnly = el<HTMLInputElement>("readonly");
const worlds = el<HTMLSelectElement>("world"), component = el<HTMLSelectElement>("component"), editor = el<HTMLTextAreaElement>("editor");
const save = el<HTMLButtonElement>("save"), reload = el<HTMLButtonElement>("reload"), filter = el<HTMLInputElement>("filter");
const allowInstall = el<HTMLInputElement>("allow-install");
const allowLifecycle = el<HTMLInputElement>("allow-lifecycle");
const allowInvoke = el<HTMLInputElement>("allow-invoke");
const createEntity = el<HTMLButtonElement>("entity-create"), deleteEntity = el<HTMLButtonElement>("entity-delete"), removeComponent = el<HTMLButtonElement>("component-remove");
const schemaPanel = new SchemaPanel(current => { if (current === world) { const generation = epoch; renderSchemas(current); void observeInstances(current, generation).catch(error => { if (generation === epoch && current === world) fail(error); }); } });
const relationshipPanel = new RelationshipPanel(subscribe, error => { invalidateConnection(error); });
const runtimePanel = new RuntimePanel();
const invocationPanel = new InvocationPanel();
const eventPanel = new EventPanel(subscribe);
const dock = new DockWorkspace(el("dock-layout"), el("dock-parking"), el("window-menu"), [
  { id: "worlds", title: "Worlds" }, { id: "entities", title: "Entities" },
  { id: "systems", title: "Systems" }, { id: "services", title: "Services" }, { id: "definitions", title: "Definitions" },
  { id: "entity-inspector", title: "Entity Inspector" }, { id: "schema-inspector", title: "Schema Inspector" }, { id: "relationships", title: "Relationships" },
  { id: "schemas", title: "Schema Packages" }, { id: "runtime", title: "Runtime" },
  { id: "invocation", title: "Invoke" }, { id: "events", title: "Events" },
]);
const catalog = new CatalogPanel(() => dock.open("schema-inspector"), packageId => { dock.open("schemas"); void schemaPanel.selectPackage(packageId); }, callableActions);
const attachments = new AttachmentsPanel({ inspect: type => catalog.inspect(type), editComponent, removeComponent: removeAttachedComponent, mutateBehaviour, callableActions });
const fieldEditor = new FieldEditor(el("field-editor"), el("field-status"), editor, () => { draftStatus(); controls(); });
editor.maxLength = TEXT_LIMIT;
let client: Client | undefined, world: World | undefined, epoch = 0, selection = 0, entityId: bigint | undefined;
let snapshot: ComponentSnapshot | undefined, canWrite = false, busy = false, baseText = "", entityIds: bigint[] = [];
let creating = false;
let worldRequest: AbortController | undefined, componentRequest: AbortController | undefined;
type Feed = { close(): Promise<boolean> };
let feeds: Feed[] = [], selectedFeed: Feed | undefined;
let instanceFeed: Feed | undefined, instanceGeneration = 0;
let subscriptions: Promise<void> = Promise.resolve();
// Abandoning a subscription handshake closes the SDK session: its server-side ID
// must be received before it can be safely unsubscribed. Drain stale handshakes,
// then close their feeds, and skip queued selections that are no longer current.
function subscribe<T extends Feed>(valid: () => boolean, open: () => Promise<T>): Promise<T | undefined> {
  const result = subscriptions.then(async () => {
    if (!valid()) return undefined;
    const feed = await open();
    if (!valid()) { await feed.close(); return undefined; }
    return feed;
  });
  subscriptions = result.then(() => {}, () => {});
  return result;
}
function message(text: string, error = false): void { el("message").textContent = text; el("message").classList.toggle("error", error); }
function fail(error: unknown): void { message(error instanceof RemoteError ? `Framework error (${error.code}): ${error.message}` : error instanceof Error ? error.message : String(error), true); }
function controls(): void {
  const connected = !!world && !!client && !client.closed, ready = !!snapshot && connected && !busy;
  save.disabled = !ready || !canWrite || fieldEditor.invalid; reload.disabled = !ready; editor.disabled = !ready || !canWrite;
  fieldEditor.enable(ready && canWrite);
  createEntity.disabled = !connected || !canWrite || creating;
  deleteEntity.disabled = !connected || !canWrite || entityId === undefined || busy;
  removeComponent.disabled = !ready || !canWrite || snapshot?.value === null;
}
function closeFeed(feed: Feed | undefined): void { if (feed) void feed.close().catch(() => {}); }
function clearSelection(): void { selection++; componentRequest?.abort(); componentRequest = undefined; closeFeed(selectedFeed); selectedFeed = undefined; snapshot = undefined; entityId = undefined; attachments.select(undefined); busy = false; editor.value = ""; fieldEditor.bind(); component.disabled = true; el("entity-title").textContent = "Select an entity"; el("edit-status").textContent = ""; el("fields").textContent = ""; el("presence").textContent = "Choose an entity and component to inspect its fields."; controls(); }
function clearWorld(): void { epoch++; instanceGeneration++; closeFeed(instanceFeed); instanceFeed = undefined; worldRequest?.abort(); worldRequest = undefined; creating = false; world = undefined; clearSelection(); entityIds = []; renderEntities(); feeds.forEach(closeFeed); feeds = []; schemaPanel.bind(undefined, false); relationshipPanel.bind(undefined, false); runtimePanel.bind(undefined, false, false); invocationPanel.bind(undefined, false); eventPanel.bind(undefined); catalog.bind(undefined); attachments.bind(undefined, false); el("schema-list").replaceChildren(); }
function connectionOptions(locked: boolean): void { readOnly.disabled = locked; allowInstall.disabled = allowLifecycle.disabled = allowInvoke.disabled = locked || readOnly.checked; }
function disconnect(): void { clearWorld(); client?.close(); client = undefined; worlds.replaceChildren(); renderWorlds(); showEditor(false); connectionOptions(false); el("status").textContent = "Disconnected"; el<HTMLButtonElement>("disconnect").disabled = true; el<HTMLButtonElement>("connect").disabled = false; message("Disconnected. Connect again to obtain fresh state."); }
function showEditor(connected: boolean): void {
  el("workspace").hidden = !connected; el("connection").hidden = connected; document.body.classList.toggle("editor-connected", connected);
  el("inspector-title").hidden = connected; el("editor-menus").hidden = !connected;
  if (!connected) closeMenus();
}
function closeMenus(focus = false): void {
  for (const menu of document.querySelectorAll<HTMLDetailsElement>("#editor-menus details[open]")) {
    menu.open = false;
    if (focus) menu.querySelector("summary")?.focus();
  }
}
el("editor-menus").addEventListener("click", event => {
  if (event.target instanceof HTMLButtonElement && !event.target.disabled) closeMenus(true);
});
el("editor-menus").addEventListener("change", event => {
  if (event.target === worlds) closeMenus(true);
});
document.addEventListener("pointerdown", event => {
  if (event.target instanceof Node && !el("editor-menus").contains(event.target)) closeMenus();
});
document.addEventListener("keydown", event => {
  if (event.key === "Escape" && document.querySelector("#editor-menus details[open]")) closeMenus(true);
});
function invalidateConnection(error: unknown): void { disconnect(); el("status").textContent = "Continuity lost"; fail(error); }
const worldList = new PagedList(el<HTMLInputElement>("world-filter"), el("world-list"), (option: HTMLOptionElement, match) => option.textContent?.toLowerCase().includes(match) ?? false, option => {
  const button = document.createElement("button"); button.textContent = option.textContent; button.setAttribute("aria-current", String(option.value === worlds.value));
  button.onclick = () => { if (worlds.value !== option.value) { worlds.value = option.value; void chooseWorld(); } }; return button;
}, "No matching worlds.");
function renderWorlds(): void { worldList.set([...worlds.options]); }
async function consume<T>(feed: AsyncIterable<T> & Feed, valid: () => boolean, update: (value: T) => void): Promise<void> {
  try { for await (const value of feed) { if (!valid()) break; update(value); } if (valid()) throw new Error("Live observation ended. Reconnect for fresh state."); }
  catch (error) { if (valid()) { invalidateConnection(error); } }
}
const entityList = new PagedList(filter, el("entity-list"), (id: bigint, match) => id.toString().includes(match), id => {
  const button = document.createElement("button"); button.textContent = `Entity ${id}`; button.setAttribute("aria-current", String(id === entityId));
  button.onclick = () => selectEntity(id);
  acceptDefinitionDrop(button, dragged => canWrite && (dragged.kind === "component" || dragged.kind === "behaviour"), dragged => { selectEntity(id); attachDefinition(dragged); });
  return button;
}, "No matching entities.");
function renderEntities(): void { el("entity-count").textContent = `${entityIds.length} entities \u00b7 live`; entityList.set(entityIds); }
function selectEntity(id: bigint): void {
  entityId = id; attachments.select(id); renderEntities(); dock.open("entity-inspector");
  el("entity-title").textContent = `Entity ${id}`; component.disabled = !component.options.length;
  void loadComponent();
}
function editComponent(type: string): void {
  if (!world || entityId === undefined || busy) return;
  dock.open("entity-inspector");
  if (component.value !== type || !snapshot) { component.value = type; void loadComponent(); }
  attachments.showComponent(type);
  el("component-editor").scrollIntoView({ block: "nearest" });
}
function callableActions(current: World, type: string, entity?: bigint): readonly { label: string; run: () => void; disabled?: boolean }[] {
  const valid = (): boolean => current === world && (entity === undefined || entity === entityId);
  return [
    { label: "Invoke Method", disabled: !client?.capabilities.includes(Capability.Invoke), run: () => { if (valid() && invocationPanel.selectTarget(current, type, entity)) dock.open("invocation"); } },
    { label: "Subscribe to Event", run: () => { if (valid() && eventPanel.selectTarget(current, type, entity)) dock.open("events"); } },
  ];
}
async function removeAttachedComponent(type: string): Promise<void> {
  const current = world, id = entityId, generation = epoch;
  if (!current || id === undefined || !canWrite || busy || client?.closed) return;
  if (component.value === type && snapshot?.value != null) { removeComponent.click(); return; }
  if (!window.confirm(`Remove ${type} from entity ${id} in world ${current.scope.world}?`)) return;
  try {
    const entity = current.entity(id), read = await current.getComponent(entity, type);
    if (generation !== epoch || id !== entityId || current !== world) return;
    await current.removeComponent(entity, type, read.revision);
    if (generation === epoch && id === entityId) { message("Component removed."); void attachments.refresh(); }
  } catch (error) { if (generation === epoch && id === entityId) fail(error); }
}
async function mutateBehaviour(type: string, remove: boolean): Promise<void> {
  const current = world, id = entityId, generation = epoch;
  if (!current || id === undefined || !canWrite || client?.closed) return;
  if (remove && !window.confirm(`Remove behaviour ${type} from entity ${id} in world ${current.scope.world}?`)) return;
  try {
    const entity = current.entity(id);
    if (remove) await current.detachBehaviour(entity, type); else await current.attachBehaviour(entity, type);
    if (generation === epoch && id === entityId) message(remove ? "Behaviour removed." : "Behaviour attached.");
  } catch (error) { if (generation === epoch && id === entityId) fail(error); }
}
function acceptDefinitionDrop(target: HTMLElement, accepts: (definition: DefinitionDrag) => boolean, action: (definition: DefinitionDrag) => void): void {
  target.addEventListener("dragover", event => {
    const dragged = catalog.dragged(event);
    if (!dragged || dragged.world !== world || !accepts(dragged) || !event.dataTransfer) return;
    event.preventDefault(); event.stopPropagation(); event.dataTransfer.dropEffect = "copy"; target.classList.add("definition-drop-target");
  });
  target.addEventListener("dragleave", event => { if (!target.contains(event.relatedTarget as Node | null)) target.classList.remove("definition-drop-target"); });
  target.addEventListener("drop", event => {
    target.classList.remove("definition-drop-target"); const dragged = catalog.dragged(event);
    if (!dragged || dragged.world !== world || !accepts(dragged) || event.dataTransfer?.getData(DEFINITION_DRAG) !== dragged.id) return;
    event.preventDefault(); event.stopPropagation(); action(dragged);
  });
}
function attachDefinition(definition: DefinitionDrag): void {
  if (!canWrite || world !== definition.world || entityId === undefined) return;
  if (definition.kind === "component") editComponent(definition.id);
  else if (definition.kind === "behaviour") void mutateBehaviour(definition.id, false);
}
acceptDefinitionDrop(el("entity-inspector"), dragged => canWrite && entityId !== undefined && (dragged.kind === "component" || dragged.kind === "behaviour"), attachDefinition);
acceptDefinitionDrop(el("schema-inspector"), () => true, dragged => catalog.inspect(dragged.id));
for (const kind of ["service", "system"] as const) acceptDefinitionDrop(el(`${kind}s`), dragged => canWrite && dragged.kind === kind, dragged => {
  const current = dragged.world, generation = epoch;
  const operation = kind === "service" ? current.declareService(dragged.id) : current.declareSystem(dragged.id);
  void operation.then(() => { if (generation === epoch) message(`${kind} declared.`); }, error => { if (generation === epoch) fail(error); });
});
function renderSchemas(current: World): void {
  relationshipPanel.schemas();
  runtimePanel.schemas();
  invocationPanel.schemas();
  eventPanel.schemas(); catalog.schemas(); attachments.schemas();
  const declarations = current.schemas.packages.flatMap(p => p.declarations);
  const previous = component.value; component.replaceChildren();
  for (const d of declarations.filter(d => d.kind === "component")) { const option = document.createElement("option"); option.value = d.id; option.textContent = d.id; component.append(option); }
  if ([...component.options].some(o => o.value === previous)) component.value = previous;
  const list = el("schema-list"); list.replaceChildren();
  for (const p of current.schemas.packages) {
    const details = document.createElement("details"), summary = document.createElement("summary"), pre = document.createElement("pre");
    summary.textContent = p.declarations.map(d => `${d.kind} ${d.id}`).join(" · "); pre.textContent = JSON.stringify(p, null, 2); details.append(summary, pre); list.append(details);
  }
}
async function loadComponent(): Promise<void> {
  const current = world, id = entityId, typeId = component.value, generation = epoch, selected = ++selection;
  componentRequest?.abort(); const request = new AbortController(); componentRequest = request;
  closeFeed(selectedFeed); selectedFeed = undefined; snapshot = undefined; busy = false; fieldEditor.bind(); controls();
  const valid = (): boolean => epoch === generation && selection === selected && world === current;
  if (!current || id === undefined || !typeId) return;
  attachments.showComponent(typeId);
  el("entity-title").textContent = `Entity ${id}`; component.disabled = false; el("edit-status").textContent = "Loading…";
  try {
    el("fields").textContent = JSON.stringify(current.schemas.component(typeId), null, 2);
    // Subscribe before reading a revision, then compare the retained snapshot to detect races.
    const feed = await subscribe(valid, () => current.subscribeQuery({ filter: { entities: [current.entity(id)] }, project: [typeId] }));
    if (!valid() || !feed) { closeFeed(feed); return; } selectedFeed = feed;
    const read = await current.getComponent(current.entity(id), typeId, { signal: request.signal });
    if (!valid()) return;
    snapshot = read; baseText = read.value === null ? "{}" : formatComponent(current, typeId, read.value); editor.value = baseText;
    fieldEditor.bind(current, typeId);
    el("presence").textContent = read.value === null ? "Component absent. Enter all schema fields to attach it." : "Component present. Saving checks the revision from this read.";
    const compare = (): void => {
      const value = feed.current?.rows[0]?.components[0] ?? null;
      const text = value === null ? "{}" : formatComponent(current, typeId, value);
      if (text !== baseText || (value === null) !== (read.value === null)) el("edit-status").textContent = "Remote value changed. Draft preserved; reload before saving or resolve a revision conflict.";
    };
    el("edit-status").textContent = canWrite ? "Revision protected" : "Read only credential"; compare(); controls();
    void consume(feed, valid, compare);
  } catch (error) { if (valid()) { closeFeed(selectedFeed); selectedFeed = undefined; fail(error); } }
}
async function chooseWorld(): Promise<void> {
  clearWorld(); renderWorlds(); const generation = epoch, session = client; if (!session || !worlds.value) { message("Connected. No authorized worlds."); return; }
  const request = new AbortController(); worldRequest = request;
  try {
    const current = await session.world(BigInt(worlds.value), { signal: request.signal }); if (generation !== epoch || session !== client) return;
    world = current; catalog.bind(current); attachments.bind(current, canWrite); renderSchemas(current); schemaPanel.bind(current, session.capabilities.includes(Capability.InstallSchema)); relationshipPanel.bind(current, canWrite); runtimePanel.bind(current, canWrite, session.capabilities.includes(Capability.Lifecycle)); invocationPanel.bind(current, session.capabilities.includes(Capability.Invoke)); eventPanel.bind(current); controls();
    const valid = (): boolean => generation === epoch && current === world;
    const entities = await subscribe(valid, () => current.subscribeQuery()); if (!valid() || !entities) { closeFeed(entities); return; } feeds.push(entities);
    const updateEntities = (): void => { entityIds = entities.current?.rows.map(r => r.entity.id) ?? []; if (entityId !== undefined && !entityIds.includes(entityId)) clearSelection(); renderEntities(); relationshipPanel.entities(entityIds); runtimePanel.entities(entityIds); invocationPanel.entities(entityIds); eventPanel.entities(entityIds); };
    updateEntities(); void consume(entities, valid, updateEntities);
    const lifecycle = current.observeLifecycle(); feeds.push(lifecycle);
    const showLifecycle = (status: LifecycleStatus): void => runtimePanel.status(status);
    void consume(lifecycle, valid, showLifecycle);
    const status = await current.lifecycle(LifecycleAction.Inspect, { signal: request.signal }); if (!valid()) return; showLifecycle(lifecycle.current ?? status);
    await observeInstances(current, generation); if (valid()) message("Connected. Choose an entity, browse schemas or inspect runtime availability.");
  } catch (error) { if (generation === epoch) { clearWorld(); fail(error); } }
}
async function observeInstances(current: World, generation: number): Promise<void> {
  const serial = ++instanceGeneration, previous = instanceFeed; instanceFeed = undefined;
  const valid = (): boolean => generation === epoch && current === world && serial === instanceGeneration;
  try {
    // A feed's reflection snapshot is immutable. Fence it before observing new types.
    if (previous) await previous.close(); if (!valid()) return;
    const instances = await subscribe(valid, () => current.subscribeInstances()); if (!valid() || !instances) { closeFeed(instances); return; } instanceFeed = instances;
    const show = (): void => { runtimePanel.instances(instances.current); catalog.instances(instances.current); attachments.instances(instances.current); el("instances").textContent = JSON.stringify(instances.current, (key, value: unknown) => key === "scope" ? undefined : key === "availability" ? (value === 2 ? "Available" : "Unavailable") : key === "status" ? ["Pending", "Ready", "Failed"][Number(value)] : typeof value === "bigint" ? value.toString() : value, 2); };
    show(); void consume(instances, valid, show);
  } catch (error) { if (valid()) { invalidateConnection(error); } throw error; }
}
el<HTMLFormElement>("connect-form").onsubmit = async event => {
  event.preventDefault(); disconnect(); const token = credential.value; credential.value = ""; const generation = epoch;
  el<HTMLButtonElement>("connect").disabled = true; connectionOptions(true); message("Connecting…");
  try {
    const capabilities: Capability[] = readOnly.checked ? [Capability.Read] : [Capability.Read, Capability.Write];
    if (!readOnly.checked && allowInstall.checked) capabilities.push(Capability.InstallSchema);
    if (!readOnly.checked && allowLifecycle.checked) capabilities.push(Capability.Lifecycle);
    if (!readOnly.checked && allowInvoke.checked) capabilities.push(Capability.Invoke);
    const session = await Client.connect(endpoint.value, token, { capabilities });
    if (generation !== epoch) { session.close(); return; } client = session; canWrite = session.capabilities.includes(Capability.Write);
    worlds.replaceChildren(); for (const handle of session.worldHandles) { const option = document.createElement("option"); option.value = handle.toString(); option.textContent = `World ${handle}`; worlds.append(option); }
    el("status").textContent = canWrite ? "Connected · Read / Write" : "Connected · Read"; el<HTMLButtonElement>("disconnect").disabled = false; showEditor(true);
    await chooseWorld();
  } catch (error) { if (generation === epoch) { el<HTMLButtonElement>("connect").disabled = false; connectionOptions(false); fail(error); } }
};
readOnly.onchange = () => { if (readOnly.checked) allowInstall.checked = allowLifecycle.checked = allowInvoke.checked = false; allowInstall.disabled = allowLifecycle.disabled = allowInvoke.disabled = readOnly.checked; };
worlds.onchange = () => { void chooseWorld(); }; el("disconnect").onclick = disconnect; component.onchange = () => { void loadComponent(); };
reload.onclick = () => { void loadComponent(); };
createEntity.onclick = async () => {
  const current = world, generation = epoch, selected = selection;
  if (!current || !canWrite || creating || client?.closed) return;
  creating = true; controls();
  try {
    const entity = await current.createEntity(); if (generation !== epoch || world !== current) return;
    if (!entityIds.includes(entity.id)) { entityIds.push(entity.id); entityIds.sort((a, b) => a < b ? -1 : a > b ? 1 : 0); }
    if (selection === selected) { filter.value = ""; selectEntity(entity.id); }
    else renderEntities();
    message(`Created entity ${entity.id} in world ${current.scope.world}.`);
  } catch (error) { if (generation === epoch) fail(error); }
  finally { if (generation === epoch) { creating = false; controls(); } }
};
deleteEntity.onclick = async () => {
  const current = world, id = entityId, generation = epoch, selected = selection;
  if (!current || id === undefined || !canWrite || busy || client?.closed) return;
  if (!window.confirm(`Delete entity ${id} in world ${current.scope.world}? Its components, behaviour attachments and incident relationships will be removed. Other entities and their stored references remain unchanged. This cannot be undone.`)) return;
  if (generation !== epoch || selected !== selection) return;
  busy = true; controls();
  try {
    await current.deleteEntity(current.entity(id)); if (generation !== epoch || world !== current) return;
    entityIds = entityIds.filter(value => value !== id);
    if (entityId === id) clearSelection();
    renderEntities(); message(`Deleted entity ${id} in world ${current.scope.world}.`);
  } catch (error) { if (generation === epoch && selected === selection) { fail(error); el("edit-status").textContent = "Deletion failed or is unconfirmed. Draft preserved; inspect current state before retrying."; } }
  finally { if (generation === epoch && selected === selection) { busy = false; controls(); } }
};
removeComponent.onclick = async () => {
  const current = world, id = entityId, typeId = component.value, read = snapshot, generation = epoch, selected = selection;
  if (!current || id === undefined || !read || read.value === null || !canWrite || busy || client?.closed) return;
  if (!window.confirm(`Remove ${typeId} from entity ${id} in world ${current.scope.world}? The last-read revision will be checked. Any unsaved draft will be discarded after successful removal.`)) return;
  if (generation !== epoch || selected !== selection) return;
  busy = true; controls();
  try {
    const removed = await current.removeComponent(current.entity(id), typeId, read.revision);
    if (generation === epoch && selected === selection) { message(removed ? "Component removed." : "Component already absent."); void attachments.refresh(); await loadComponent(); }
  } catch (error) { if (generation === epoch && selected === selection) { fail(error); el("edit-status").textContent = "Removal failed or is unconfirmed. Draft preserved; reload before retrying."; } }
  finally { if (generation === epoch && selected === selection) { busy = false; controls(); } }
};
function draftStatus(): void { if (!el("edit-status").textContent?.startsWith("Remote value changed")) el("edit-status").textContent = editor.value === baseText && !fieldEditor.invalid ? "Revision protected" : "Unsaved draft · revision protected"; }
editor.oninput = () => { fieldEditor.sync(); draftStatus(); controls(); };
save.onclick = async () => {
  const current = world, id = entityId, typeId = component.value, read = snapshot, selected = selection, generation = epoch;
  if (!current || id === undefined || !read || !canWrite || busy || fieldEditor.invalid) return;
  busy = true; controls();
  try { await current.setComponent(current.entity(id), typeId, parseComponent(current, typeId, editor.value), read.revision);
    if (epoch === generation && selection === selected) { message("Component saved."); void attachments.refresh(); await loadComponent(); }
  } catch (error) { if (epoch === generation && selection === selected) { fail(error); el("edit-status").textContent = "Save failed. Draft preserved; reload to read the current revision."; } }
  finally { if (epoch === generation && selection === selected) { busy = false; controls(); } }
};
el("refresh").onclick = async () => { const current = world, generation = epoch; if (!current) return;
  try { await current.refreshSchemas(); if (generation !== epoch) return; renderSchemas(current); await observeInstances(current, generation); if (generation === epoch) message("Schema snapshot refreshed. Component drafts are preserved."); }
  catch (error) { if (generation === epoch) fail(error); }
};
window.addEventListener("pagehide", disconnect);
