import { Client, Capability, LifecycleAction, RemoteError } from "@framework/world-sdk";
import type { World, ComponentSnapshot, LifecycleStatus } from "@framework/world-sdk";
import { formatComponent, parseComponent, TEXT_LIMIT } from "./values.js";
import { SchemaPanel } from "./schema-ui.js";
import { RelationshipPanel } from "./relationship-ui.js";
import { RuntimePanel } from "./runtime-ui.js";
import { InvocationPanel } from "./invocation-ui.js";
import { EventPanel } from "./event-ui.js";

function el<T extends HTMLElement>(id: string): T { const node = document.getElementById(id); if (!node) throw new Error(`Missing UI element: ${id}`); return node as T; }
const endpoint = el<HTMLInputElement>("endpoint"), credential = el<HTMLInputElement>("credential"), readOnly = el<HTMLInputElement>("readonly");
const worlds = el<HTMLSelectElement>("world"), component = el<HTMLSelectElement>("component"), editor = el<HTMLTextAreaElement>("editor");
const save = el<HTMLButtonElement>("save"), reload = el<HTMLButtonElement>("reload"), filter = el<HTMLInputElement>("filter");
const allowInstall = el<HTMLInputElement>("allow-install");
const allowLifecycle = el<HTMLInputElement>("allow-lifecycle");
const allowInvoke = el<HTMLInputElement>("allow-invoke");
const createEntity = el<HTMLButtonElement>("entity-create"), deleteEntity = el<HTMLButtonElement>("entity-delete"), removeComponent = el<HTMLButtonElement>("component-remove");
const schemaPanel = new SchemaPanel(current => { if (current === world) { const generation = epoch; renderSchemas(current); void observeInstances(current, generation).catch(error => { if (generation === epoch && current === world) fail(error); }); } });
const relationshipPanel = new RelationshipPanel(subscribe, error => { clearWorld(); el("status").textContent = "Continuity lost"; fail(error); });
const runtimePanel = new RuntimePanel();
const invocationPanel = new InvocationPanel();
const eventPanel = new EventPanel(subscribe);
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
  save.disabled = !ready || !canWrite; reload.disabled = !ready; editor.disabled = !ready || !canWrite;
  createEntity.disabled = !connected || !canWrite || creating;
  deleteEntity.disabled = !connected || !canWrite || entityId === undefined || busy;
  removeComponent.disabled = !ready || !canWrite || snapshot?.value === null;
}
function closeFeed(feed: Feed | undefined): void { if (feed) void feed.close().catch(() => {}); }
function clearSelection(): void { selection++; componentRequest?.abort(); componentRequest = undefined; closeFeed(selectedFeed); selectedFeed = undefined; snapshot = undefined; entityId = undefined; busy = false; editor.value = ""; component.disabled = true; el("entity-title").textContent = "Select an entity"; el("edit-status").textContent = ""; el("fields").textContent = ""; el("presence").textContent = "Choose an entity and component to inspect its fields."; controls(); }
function clearWorld(): void { epoch++; instanceGeneration++; closeFeed(instanceFeed); instanceFeed = undefined; worldRequest?.abort(); worldRequest = undefined; creating = false; world = undefined; clearSelection(); entityIds = []; renderEntities(); feeds.forEach(closeFeed); feeds = []; schemaPanel.bind(undefined, false); relationshipPanel.bind(undefined, false); runtimePanel.bind(undefined, false, false); invocationPanel.bind(undefined, false); eventPanel.bind(undefined); el("workspace").hidden = true; }
function connectionOptions(locked: boolean): void { readOnly.disabled = locked; allowInstall.disabled = allowLifecycle.disabled = allowInvoke.disabled = locked || readOnly.checked; }
function disconnect(): void { clearWorld(); client?.close(); client = undefined; connectionOptions(false); el("status").textContent = "Disconnected"; el<HTMLButtonElement>("disconnect").disabled = true; el<HTMLButtonElement>("connect").disabled = false; message("Disconnected. Connect again to obtain fresh state."); }
async function consume<T>(feed: AsyncIterable<T> & Feed, valid: () => boolean, update: (value: T) => void): Promise<void> {
  try { for await (const value of feed) { if (!valid()) break; update(value); } if (valid()) throw new Error("Live observation ended. Reconnect for fresh state."); }
  catch (error) { if (valid()) { clearWorld(); el("status").textContent = "Continuity lost"; fail(error); } }
}
function renderEntities(): void {
  const list = el("entity-list"), match = filter.value.trim(); list.replaceChildren();
  el("entity-count").textContent = `${entityIds.length} entities · live`;
  for (const id of entityIds.filter(id => id.toString().includes(match))) {
    const button = document.createElement("button"); button.textContent = `Entity ${id}`; button.setAttribute("aria-current", String(id === entityId));
    button.onclick = () => { entityId = id; renderEntities(); void loadComponent(); }; list.append(button);
  }
  if (!list.childElementCount) list.textContent = "No matching entities.";
}
function renderSchemas(current: World): void {
  relationshipPanel.schemas();
  runtimePanel.schemas();
  invocationPanel.schemas();
  eventPanel.schemas();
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
  closeFeed(selectedFeed); selectedFeed = undefined; snapshot = undefined; busy = false; controls();
  const valid = (): boolean => epoch === generation && selection === selected && world === current;
  if (!current || id === undefined || !typeId) return;
  el("entity-title").textContent = `Entity ${id}`; component.disabled = false; el("edit-status").textContent = "Loading…";
  try {
    el("fields").textContent = JSON.stringify(current.schemas.component(typeId), null, 2);
    // Subscribe before reading a revision, then compare the retained snapshot to detect races.
    const feed = await subscribe(valid, () => current.subscribeQuery({ filter: { entities: [current.entity(id)] }, project: [typeId] }));
    if (!valid() || !feed) { closeFeed(feed); return; } selectedFeed = feed;
    const read = await current.getComponent(current.entity(id), typeId, { signal: request.signal });
    if (!valid()) return;
    snapshot = read; baseText = read.value === null ? "{}" : formatComponent(current, typeId, read.value); editor.value = baseText;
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
  clearWorld(); const generation = epoch, session = client; if (!session) return;
  const request = new AbortController(); worldRequest = request;
  try {
    const current = await session.world(BigInt(worlds.value), { signal: request.signal }); if (generation !== epoch || session !== client) return;
    world = current; el("workspace").hidden = false; renderSchemas(current); schemaPanel.bind(current, session.capabilities.includes(Capability.InstallSchema)); relationshipPanel.bind(current, canWrite); runtimePanel.bind(current, canWrite, session.capabilities.includes(Capability.Lifecycle)); invocationPanel.bind(current, session.capabilities.includes(Capability.Invoke)); eventPanel.bind(current); controls();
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
    const show = (): void => { runtimePanel.instances(instances.current); el("instances").textContent = JSON.stringify(instances.current, (key, value: unknown) => key === "scope" ? undefined : key === "availability" ? (value === 2 ? "Available" : "Unavailable") : key === "status" ? ["Pending", "Ready", "Failed"][Number(value)] : typeof value === "bigint" ? value.toString() : value, 2); };
    show(); void consume(instances, valid, show);
  } catch (error) { if (valid()) { clearWorld(); el("status").textContent = "Continuity lost"; fail(error); } throw error; }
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
    el("status").textContent = canWrite ? "Connected · Read / Write" : "Connected · Read"; el<HTMLButtonElement>("disconnect").disabled = false;
    await chooseWorld();
  } catch (error) { if (generation === epoch) { el<HTMLButtonElement>("connect").disabled = false; connectionOptions(false); fail(error); } }
};
readOnly.onchange = () => { if (readOnly.checked) allowInstall.checked = allowLifecycle.checked = allowInvoke.checked = false; allowInstall.disabled = allowLifecycle.disabled = allowInvoke.disabled = readOnly.checked; };
worlds.onchange = () => { void chooseWorld(); }; el("disconnect").onclick = disconnect; component.onchange = () => { void loadComponent(); }; filter.oninput = renderEntities;
reload.onclick = () => { void loadComponent(); };
createEntity.onclick = async () => {
  const current = world, generation = epoch, selected = selection;
  if (!current || !canWrite || creating || client?.closed) return;
  creating = true; controls();
  try {
    const entity = await current.createEntity(); if (generation !== epoch || world !== current) return;
    if (!entityIds.includes(entity.id)) { entityIds.push(entity.id); entityIds.sort((a, b) => a < b ? -1 : a > b ? 1 : 0); }
    if (selection === selected) { filter.value = ""; entityId = entity.id; renderEntities(); void loadComponent(); }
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
    if (generation === epoch && selected === selection) { message(removed ? "Component removed." : "Component already absent."); await loadComponent(); }
  } catch (error) { if (generation === epoch && selected === selection) { fail(error); el("edit-status").textContent = "Removal failed or is unconfirmed. Draft preserved; reload before retrying."; } }
  finally { if (generation === epoch && selected === selection) { busy = false; controls(); } }
};
editor.oninput = () => { el("edit-status").textContent = editor.value === baseText ? "Revision protected" : "Unsaved draft · revision protected"; };
save.onclick = async () => {
  const current = world, id = entityId, typeId = component.value, read = snapshot, selected = selection, generation = epoch;
  if (!current || id === undefined || !read || !canWrite || busy) return;
  busy = true; controls();
  try { await current.setComponent(current.entity(id), typeId, parseComponent(current, typeId, editor.value), read.revision);
    if (epoch === generation && selection === selected) { message("Component saved."); await loadComponent(); }
  } catch (error) { if (epoch === generation && selection === selected) { fail(error); el("edit-status").textContent = "Save failed. Draft preserved; reload to read the current revision."; } }
  finally { if (epoch === generation && selection === selected) { busy = false; controls(); } }
};
el("refresh").onclick = async () => { const current = world, generation = epoch; if (!current) return;
  try { await current.refreshSchemas(); if (generation !== epoch) return; renderSchemas(current); await observeInstances(current, generation); if (generation === epoch) message("Schema snapshot refreshed. Component drafts are preserved."); }
  catch (error) { if (generation === epoch) fail(error); }
};
for (const tab of document.querySelectorAll<HTMLButtonElement>("[data-view]")) tab.onclick = () => {
  for (const button of document.querySelectorAll<HTMLButtonElement>("[data-view]")) { const active = button === tab; button.setAttribute("aria-pressed", String(active)); el(button.dataset.view!).hidden = !active; }
};
window.addEventListener("pagehide", disconnect);
