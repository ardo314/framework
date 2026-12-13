/** Persistent declarations and cooperative lifecycle control; never execution ownership. */
import { LifecycleAction, RemoteError, ValueError, WorldState } from "@framework/world-sdk";
import type { Instances, LifecycleStatus, World } from "@framework/world-sdk";
import { EntityDraft } from "./entity-draft.js";
function node<T extends HTMLElement>(id: string): T {
  const found = document.getElementById(id); if (!found) throw new Error(`Missing runtime UI: ${id}`); return found as T;
}
function entityId(text: string): bigint {
  if (!/^[1-9][0-9]{0,19}$/.test(text) || BigInt(text) >= 1n << 64n) throw new ValueError("Entity ID must be a positive 64-bit decimal integer."); return BigInt(text);
}
type Kind = "behaviour" | "service" | "system";
export class RuntimePanel {
  #world: World | undefined; #epoch = 0; #write = false; #lifecycle = false; #busy = false;
  #status: LifecycleStatus | undefined;
  #kind = node<HTMLSelectElement>("runtime-kind"); #type = node<HTMLSelectElement>("runtime-type"); #entity = node<HTMLInputElement>("runtime-entity");
  #entityDraft = new EntityDraft(this.#entity);
  constructor() {
    this.#kind.onchange = () => this.schemas(); this.#entity.oninput = () => this.#controls();
    node("runtime-declare").onclick = () => { void this.#declare(); };
    for (const [id, action] of [["runtime-start", LifecycleAction.Start], ["runtime-pause", LifecycleAction.Pause], ["runtime-stop", LifecycleAction.Stop]] as const)
      node(id).onclick = () => { void this.#transition(action); };
  }
  bind(world: World | undefined, write: boolean, lifecycle: boolean): void {
    this.#epoch++; this.#world = world; this.#write = write; this.#lifecycle = lifecycle; this.#busy = false; this.#status = undefined;
    this.#kind.value = "behaviour"; this.#entityDraft.reset(); this.#type.replaceChildren(); node("runtime-entities").replaceChildren();
    node("runtime-state").textContent = "Loading lifecycle…"; node("lifecycle").textContent = "Loading lifecycle…";
    node("runtime-instances").replaceChildren(); node("runtime-reports").replaceChildren(); node("instances").textContent = "Loading…"; this.#say("");
    node("runtime-permission").textContent = lifecycle ? "Lifecycle granted for this session. Instance declarations use Write; no execution registration is requested." : "Lifecycle inspection only. Reconnect with Allow lifecycle changes and a credential granting Lifecycle to change state.";
    this.schemas();
  }
  #say(text: string, error = false): void { node("runtime-status").textContent = text; node("runtime-status").classList.toggle("error", error); }
  schemas(): void {
    const previous = this.#type.value; this.#type.replaceChildren();
    for (const d of this.#world?.schemas.packages.flatMap(p => p.declarations) ?? []) {
      if (d.kind !== this.#kind.value) continue;
      const option = document.createElement("option"); option.value = d.id; option.textContent = d.id; this.#type.append(option);
    }
    if ([...this.#type.options].some(o => o.value === previous)) this.#type.value = previous;
    this.#controls();
  }
  entities(ids: readonly bigint[]): void {
    const list = node("runtime-entities"); list.replaceChildren(); for (const id of ids) { const option = document.createElement("option"); option.value = id.toString(); list.append(option); }
    this.#entityDraft.suggest(ids[0]); this.#controls();
  }
  status(status: LifecycleStatus): void {
    if (status.scope !== this.#world?.scope || (this.#status && status.generation < this.#status.generation)) return;
    this.#status = status; const text = `${["Inactive", "Running", "Paused"][status.state]} · generation ${status.generation}`;
    node("runtime-state").textContent = node("lifecycle").textContent = text; this.#controls();
  }
  instances(snapshot: Instances | null): void {
    if (!snapshot || snapshot.scope !== this.#world?.scope) return;
    const epoch = this.#epoch, list = node("runtime-instances"); list.replaceChildren();
    const row = (kind: Kind, typeId: string, availability: number, entity?: bigint): void => {
      const item = document.createElement("div"), text = document.createElement("span"), remove = document.createElement("button");
      item.dataset.kind = kind; item.dataset.type = typeId; if (entity !== undefined) item.dataset.entity = entity.toString();
      text.textContent = `${kind} ${typeId}${entity === undefined ? "" : ` · entity ${entity}`} · ${availability === 2 ? "Available" : "Unavailable"}`;
      remove.textContent = kind === "behaviour" ? "Detach behaviour" : "Remove declaration"; remove.className = "danger";
      remove.onclick = () => { if (epoch === this.#epoch) void this.#remove(kind, typeId, entity); }; item.append(text, remove); list.append(item);
    };
    for (const instance of snapshot.behaviours) row("behaviour", instance.address.typeId, instance.availability, instance.address.entity.id);
    for (const kind of ["service", "system"] as const) for (const instance of snapshot[kind === "service" ? "services" : "systems"]) row(kind, instance.typeId, instance.availability);
    if (!list.childElementCount) list.textContent = "No declared instances.";
    const reports = node("runtime-reports"); reports.replaceChildren();
    snapshot.reports.forEach((report, index) => { const p = document.createElement("p"); p.textContent = `Plugin report ${index + 1}: ${["Pending", "Ready", "Failed"][report.status]}${report.message ? ` · ${report.message}` : ""}`; reports.append(p); });
    if (!reports.childElementCount) reports.textContent = "No plugin reports."; this.#controls();
  }
  #controls(): void {
    const connected = !!this.#world, editable = connected && this.#write && !this.#busy, control = connected && this.#lifecycle && !this.#busy && !!this.#status;
    this.#kind.disabled = this.#type.disabled = !editable; this.#entity.disabled = !editable || this.#kind.value !== "behaviour";
    let validEntity = true; if (this.#kind.value === "behaviour") { try { entityId(this.#entity.value); } catch { validEntity = false; } }
    node<HTMLButtonElement>("runtime-declare").disabled = !editable || !this.#type.value || !validEntity;
    for (const button of node("runtime-instances").querySelectorAll<HTMLButtonElement>("button")) button.disabled = !editable;
    node<HTMLButtonElement>("runtime-start").disabled = !control || this.#status?.state === WorldState.Running;
    node("runtime-start").textContent = this.#status?.state === WorldState.Paused ? "Resume" : "Start";
    node<HTMLButtonElement>("runtime-pause").disabled = !control || this.#status?.state !== WorldState.Running;
    node<HTMLButtonElement>("runtime-stop").disabled = !control || this.#status?.state === WorldState.Inactive;
  }
  #error(error: unknown): string { return error instanceof RemoteError ? `Framework error (${error.code}): ${error.message}` : error instanceof Error ? error.message : String(error); }
  async #run(operation: () => Promise<unknown>, success: string): Promise<void> {
    const epoch = this.#epoch; this.#busy = true; this.#controls();
    try { await operation(); if (epoch === this.#epoch) this.#say(success); }
    catch (error) { if (epoch === this.#epoch) this.#say(`${this.#error(error)} Input preserved; inspect state before retrying an uncertain outcome.`, true); }
    finally { if (epoch === this.#epoch) { this.#busy = false; this.#controls(); } }
  }
  async #declare(): Promise<void> {
    const world = this.#world; if (!world || !this.#write || this.#busy || !this.#type.value) return;
    const kind = this.#kind.value, type = this.#type.value;
    let entity: bigint | undefined; try { if (kind === "behaviour") entity = entityId(this.#entity.value); } catch (error) { this.#say(this.#error(error), true); return; }
    await this.#run(() => entity !== undefined ? world.attachBehaviour(world.entity(entity), type) : kind === "service" ? world.declareService(type) : world.declareSystem(type), "Instance declared (idempotent). Registration availability is separate.");
  }
  async #remove(kind: Kind, type: string, entity?: bigint): Promise<void> {
    const world = this.#world, epoch = this.#epoch; if (!world || !this.#write || this.#busy) return;
    if (!window.confirm(`Remove ${kind} ${type}${entity === undefined ? "" : ` from entity ${entity}`} in world ${world.scope.world}? Entity/component data remains unchanged; a registered implementation can reject removal.`)) return;
    if (epoch !== this.#epoch) return;
    await this.#run(async () => { await (kind === "behaviour" && entity !== undefined ? world.detachBehaviour(world.entity(entity), type) : kind === "service" ? world.removeService(type) : world.removeSystem(type)); }, "Instance declaration removed or already absent.");
  }
  async #transition(action: LifecycleAction): Promise<void> {
    const world = this.#world, epoch = this.#epoch; if (!world || !this.#lifecycle || this.#busy || !this.#status) return;
    if (action === LifecycleAction.Stop && !window.confirm(`Request cooperative stop in world ${world.scope.world}? New admissions stop and existing work receives cancellation; data and declarations remain intact. Plugins report their own progress.`)) return;
    if (epoch !== this.#epoch) return;
    await this.#run(async () => { const status = await world.lifecycle(action); if (epoch === this.#epoch) this.status(status); }, "Lifecycle request accepted. Plugin readiness and reports remain independent.");
  }
}
