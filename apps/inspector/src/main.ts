import { Client, Capability, LifecycleAction, RemoteError } from "@framework/world-sdk";
import type { World, ComponentSnapshot } from "@framework/world-sdk";
import { formatComponent, parseComponent, TEXT_LIMIT } from "./values.js";
import { SchemaPanel } from "./schema-ui.js";

function el<T extends HTMLElement>(id: string): T { const node = document.getElementById(id); if (!node) throw new Error(`Missing UI element: ${id}`); return node as T; }
const endpoint = el<HTMLInputElement>("endpoint"), credential = el<HTMLInputElement>("credential"), readOnly = el<HTMLInputElement>("readonly");
const worlds = el<HTMLSelectElement>("world"), component = el<HTMLSelectElement>("component"), editor = el<HTMLTextAreaElement>("editor");
const save = el<HTMLButtonElement>("save"), reload = el<HTMLButtonElement>("reload"), filter = el<HTMLInputElement>("filter");
const allowInstall = el<HTMLInputElement>("allow-install");
const schemaPanel = new SchemaPanel(current => { if (current === world) renderSchemas(current); });
editor.maxLength = TEXT_LIMIT;
let client: Client | undefined, world: World | undefined, epoch = 0, selection = 0, entityId: bigint | undefined;
let snapshot: ComponentSnapshot | undefined, canWrite = false, busy = false, baseText = "", entityIds: bigint[] = [];
let worldRequest: AbortController | undefined, componentRequest: AbortController | undefined;
type Feed = { close(): Promise<boolean> };
let feeds: Feed[] = [], selectedFeed: Feed | undefined;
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
function controls(): void { const ready = !!snapshot && !!world && !client?.closed && !busy; save.disabled = !ready || !canWrite; reload.disabled = !ready; editor.disabled = !ready || !canWrite; }
function closeFeed(feed: Feed | undefined): void { if (feed) void feed.close().catch(() => {}); }
function clearSelection(): void { selection++; componentRequest?.abort(); componentRequest = undefined; closeFeed(selectedFeed); selectedFeed = undefined; snapshot = undefined; entityId = undefined; busy = false; editor.value = ""; component.disabled = true; el("entity-title").textContent = "Select an entity"; el("edit-status").textContent = ""; controls(); }
function clearWorld(): void { epoch++; worldRequest?.abort(); worldRequest = undefined; clearSelection(); feeds.forEach(closeFeed); feeds = []; world = undefined; schemaPanel.bind(undefined, false); el("workspace").hidden = true; }
function connectionOptions(locked: boolean): void { readOnly.disabled = locked; allowInstall.disabled = locked || readOnly.checked; }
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
    world = current; el("workspace").hidden = false; renderSchemas(current); schemaPanel.bind(current, session.capabilities.includes(Capability.InstallSchema));
    const valid = (): boolean => generation === epoch && current === world;
    const entities = await subscribe(valid, () => current.subscribeQuery()); if (!valid() || !entities) { closeFeed(entities); return; } feeds.push(entities);
    const updateEntities = (): void => { entityIds = entities.current?.rows.map(r => r.entity.id) ?? []; if (entityId !== undefined && !entityIds.includes(entityId)) clearSelection(); renderEntities(); };
    updateEntities(); void consume(entities, valid, updateEntities);
    const lifecycle = current.observeLifecycle(); feeds.push(lifecycle);
    const showLifecycle = (status: { state: number; generation: bigint }): void => { el("lifecycle").textContent = `${["Inactive", "Running", "Paused"][status.state] ?? "Unknown"} · generation ${status.generation}`; };
    void consume(lifecycle, valid, showLifecycle);
    const status = await current.lifecycle(LifecycleAction.Inspect, { signal: request.signal }); if (!valid()) return; showLifecycle(lifecycle.current ?? status);
    const instances = await subscribe(valid, () => current.subscribeInstances()); if (!valid() || !instances) { closeFeed(instances); return; } feeds.push(instances);
    const showInstances = (): void => { el("instances").textContent = JSON.stringify(instances.current, (key, value: unknown) => key === "scope" ? undefined : key === "availability" ? (value === 2 ? "Available" : "Unavailable") : key === "status" ? ["Pending", "Ready", "Failed"][Number(value)] : typeof value === "bigint" ? value.toString() : value, 2); };
    showInstances(); void consume(instances, valid, showInstances); message("Connected. Choose an entity, browse schemas or inspect runtime availability.");
  } catch (error) { if (generation === epoch) { clearWorld(); fail(error); } }
}
el<HTMLFormElement>("connect-form").onsubmit = async event => {
  event.preventDefault(); disconnect(); const token = credential.value; credential.value = ""; const generation = epoch;
  el<HTMLButtonElement>("connect").disabled = true; connectionOptions(true); message("Connecting…");
  try {
    const capabilities: Capability[] = readOnly.checked ? [Capability.Read] : [Capability.Read, Capability.Write];
    if (!readOnly.checked && allowInstall.checked) capabilities.push(Capability.InstallSchema);
    const session = await Client.connect(endpoint.value, token, { capabilities });
    if (generation !== epoch) { session.close(); return; } client = session; canWrite = session.capabilities.includes(Capability.Write);
    worlds.replaceChildren(); for (const handle of session.worldHandles) { const option = document.createElement("option"); option.value = handle.toString(); option.textContent = `World ${handle}`; worlds.append(option); }
    el("status").textContent = canWrite ? "Connected · Read / Write" : "Connected · Read"; el<HTMLButtonElement>("disconnect").disabled = false;
    await chooseWorld();
  } catch (error) { if (generation === epoch) { el<HTMLButtonElement>("connect").disabled = false; connectionOptions(false); fail(error); } }
};
readOnly.onchange = () => { if (readOnly.checked) allowInstall.checked = false; allowInstall.disabled = readOnly.checked; };
worlds.onchange = () => { void chooseWorld(); }; el("disconnect").onclick = disconnect; component.onchange = () => { void loadComponent(); }; filter.oninput = renderEntities;
reload.onclick = () => { void loadComponent(); };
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
  try { await current.refreshSchemas(); if (generation !== epoch) return; renderSchemas(current); message("Schema snapshot refreshed. Component drafts are preserved."); }
  catch (error) { if (generation === epoch) fail(error); }
};
for (const tab of document.querySelectorAll<HTMLButtonElement>("[data-view]")) tab.onclick = () => {
  for (const button of document.querySelectorAll<HTMLButtonElement>("[data-view]")) { const active = button === tab; button.setAttribute("aria-pressed", String(active)); el(button.dataset.view!).hidden = !active; }
};
window.addEventListener("pagehide", disconnect);
