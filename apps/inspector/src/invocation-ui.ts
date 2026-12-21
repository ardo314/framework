/** Reflected calls. Execution and contract validation remain public SDK operations. */
import { CancelledError, Named, RemoteError, Result, StreamError, TimeoutError, ValueError } from "@framework/world-sdk";
import type { Definition, Member, StreamValue, ValueType, World } from "@framework/world-sdk";
import { formatCallValue, formatValue, parseCallValue, parseValue, TEXT_LIMIT } from "./values.js";
import { EntityDraft } from "./entity-draft.js";
import { StreamPanel } from "./stream-ui.js";
type Method = Extract<Member, { kind: "function" }>;
interface ReflectedMethod { readonly member: Method; readonly origin: string; readonly finite: boolean; }
function node<T extends HTMLElement>(id: string): T {
  const found = document.getElementById(id); if (!found) throw new Error(`Missing invocation UI: ${id}`); return found as T;
}
function finite(world: World, roots: readonly ValueType[], take: () => void): boolean {
  const todo: (ValueType | Definition)[] = [...roots], seen = new Set<string>();
  while (todo.length) {
    take(); if (todo.length > 32768) throw new ValueError("Reflected signature work limit exceeded.");
    const type = todo.pop()!;
    if (type.kind === "stream") return false;
    if (type.kind === "named") { if (!seen.has(type.value)) { seen.add(type.value); todo.push(world.schemas.definition(type.value)); } }
    else if (type.kind === "record") todo.push(...type.fields.map(f => f.value));
    else if (type.kind === "alias" || type.kind === "list" || type.kind === "option") todo.push(type.value);
    else if (type.kind === "tuple") todo.push(...type.value);
    else if (type.kind === "result") { if (type.value.ok) todo.push(type.value.ok); if (type.value.error) todo.push(type.value.error); }
    else if (type.kind === "variant") for (const item of type.cases) if (item.payload) todo.push(item.payload);
  }
  return true;
}
export function reflectedMethods(world: World, concrete: string): ReadonlyMap<string, ReflectedMethod> {
  const todo = [concrete], seen = new Set<string>(), found = new Map<string, ReflectedMethod>(); let work = 32768;
  const take = (): void => { if (--work < 0) throw new ValueError("Reflected contract work limit exceeded."); };
  while (todo.length) {
    if (--work < 0 || todo.length > 32768) throw new ValueError("Reflected inheritance work limit exceeded.");
    const id = todo.pop()!; if (seen.has(id)) continue; seen.add(id);
    const declaration = world.schemas.declaration(id);
    for (const member of declaration.members) {
      if (--work < 0) throw new ValueError("Reflected method work limit exceeded.");
      if (member.kind === "function" && !found.has(member.name)) found.set(member.name, { member, origin: id, finite: finite(world, [...member.parameters.map(p => p.value), ...(member.result ? [member.result] : [])], take) });
    }
    todo.push(...declaration.implements);
  }
  return new Map([...found].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0));
}
function domainArm(world: World, type: ValueType | null, value: unknown): boolean | undefined {
  let work = 32;
  while (type?.kind === "named") {
    if (--work < 0) throw new ValueError("Result alias depth limit exceeded.");
    const definition = world.schemas.definition(type.value); if (definition.kind !== "alias") return undefined;
    if (!(value instanceof Named)) throw new ValueError("Invalid named result."); value = value.value; type = definition.value;
  }
  return type?.kind === "result" && value instanceof Result ? value.ok : undefined;
}
export class InvocationPanel {
  #world: World | undefined; #epoch = 0; #selection = 0; #invoke = false;
  #pending: AbortController | undefined; #methods: ReadonlyMap<string, ReflectedMethod> = new Map();
  #target = node<HTMLSelectElement>("invoke-target"); #method = node<HTMLSelectElement>("invoke-method");
  #entity = node<HTMLInputElement>("invoke-entity"); #arguments = node<HTMLTextAreaElement>("invoke-arguments"); #deadline = node<HTMLInputElement>("invoke-deadline");
  #entityDraft = new EntityDraft(this.#entity);
  constructor() {
    this.#arguments.maxLength = TEXT_LIMIT;
    this.#target.onchange = () => this.#discover(); this.#method.onchange = () => this.#select();
    this.#entity.oninput = () => { this.#abandon(); this.#controls(); };
    this.#deadline.oninput = () => this.#controls();
    node("invoke-call").onclick = () => { void this.#call(); };
    node("invoke-cancel").onclick = () => this.#pending?.abort();
  }
  #say(text: string, kind = "info"): void { node("invoke-status").textContent = text; node("invoke-status").dataset.kind = kind; }
  #abandon(): void { this.#selection++; this.#pending?.abort(); this.#pending = undefined; node("invoke-result").textContent = ""; this.#clearStreams(); this.#say(""); }
  #clearStreams(): void { node("invoke-streams").hidden = true; for (const id of ["stream-channels", "stream-log", "stream-count", "stream-status"]) node(id).replaceChildren(); }
  bind(world: World | undefined, invoke: boolean): void {
    this.#epoch++; this.#abandon(); this.#world = world; this.#invoke = invoke; this.#entityDraft.reset();
    this.#target.replaceChildren(); node("invoke-entities").replaceChildren();
    node("invoke-permission").textContent = invoke ? "Invoke granted for this session. Calls execute on native implementation owners." : "Invocation unavailable. Reconnect with Allow invocation and a credential granting Invoke. Reflection remains browsable.";
    this.schemas();
  }
  selectTarget(world: World, type: string, entity?: bigint): boolean {
    if (world !== this.#world || ![...this.#target.options].some(option => option.value === type)) return false;
    const changed = this.#target.value !== type;
    const entityChanged = entity !== undefined && this.#entity.value !== entity.toString();
    if (entity !== undefined) this.#entityDraft.select(entity);
    if (changed) { this.#target.value = type; this.#discover(); }
    else if (entityChanged) { this.#abandon(); this.#controls(); }
    return true;
  }
  entities(ids: readonly bigint[]): void {
    const list = node("invoke-entities"); list.replaceChildren(); for (const id of ids) { const option = document.createElement("option"); option.value = id.toString(); list.append(option); }
    this.#entityDraft.suggest(ids[0]); this.#controls();
  }
  schemas(): void {
    const previous = this.#target.value; this.#target.replaceChildren();
    for (const d of this.#world?.schemas.packages.flatMap(p => p.declarations) ?? []) {
      if (d.kind !== "service" && d.kind !== "behaviour") continue;
      const option = document.createElement("option"); option.value = d.id; option.textContent = `${d.kind} ${d.id}`; this.#target.append(option);
    }
    if ([...this.#target.options].some(o => o.value === previous)) this.#target.value = previous;
    // Installed versions are immutable: preserve a same-target draft and in-flight call.
    if (previous && previous === this.#target.value) { this.#controls(); return; }
    this.#discover();
  }
  #discover(): void {
    this.#abandon(); this.#methods = new Map(); this.#method.replaceChildren();
    let failure: unknown;
    try { if (this.#world && this.#target.value) this.#methods = reflectedMethods(this.#world, this.#target.value); }
    catch (error) { failure = error; }
    for (const [name, description] of this.#methods) { const option = document.createElement("option"); option.value = name; option.textContent = name + (description.finite ? "" : " (streaming)"); this.#method.append(option); }
    this.#select();
    if (failure) this.#say(failure instanceof Error ? failure.message : String(failure), "input");
  }
  #select(): void {
    this.#abandon(); this.#arguments.value = "[]"; const description = this.#methods.get(this.#method.value);
    node("invoke-origin").textContent = description ? `Declared on ${description.origin} · concrete fingerprint ${this.#world!.schemas.fingerprint(this.#target.value)}` : "No callable methods on this target.";
    node("invoke-signature").textContent = description ? JSON.stringify(description.member, null, 2) : "";
    if (description && !description.finite) this.#say('Stream-bearing method. Use {"stream":"1"} for new input handles. Send or read items explicitly after invocation.');
    this.#controls();
  }
  #entityId(): bigint {
    const text = this.#entity.value; if (!/^[1-9][0-9]{0,19}$/.test(text) || BigInt(text) >= 1n << 64n) throw new ValueError("Behaviour entity ID must be a positive 64-bit decimal integer."); return BigInt(text);
  }
  #controls(): void {
    const connected = !!this.#world, pending = !!this.#pending, description = this.#methods.get(this.#method.value);
    const behaviour = connected && !!this.#target.value && this.#world!.schemas.declaration(this.#target.value).kind === "behaviour";
    let entity = true; if (behaviour) { try { this.#entityId(); } catch { entity = false; } }
    const deadline = this.#deadline.valueAsNumber, validDeadline = Number.isSafeInteger(deadline) && deadline >= 1 && deadline <= 60000;
    this.#target.disabled = !connected || !this.#target.options.length; this.#method.disabled = !connected || !this.#method.options.length;
    this.#entity.disabled = !behaviour; this.#arguments.disabled = !connected || !this.#invoke || pending || !description;
    this.#deadline.disabled = !connected || !this.#invoke || pending;
    node<HTMLButtonElement>("invoke-call").disabled = !connected || !this.#invoke || pending || !description || !entity || !validDeadline;
    node<HTMLButtonElement>("invoke-cancel").disabled = !pending;
  }
  async #call(): Promise<void> {
    const world = this.#world, epoch = this.#epoch, selected = this.#selection, description = this.#methods.get(this.#method.value);
    if (!world || !this.#invoke || this.#pending || !description) return;
    const member = description.member, target = this.#target.value, parameters: ValueType = { kind: "tuple", value: member.parameters.map(p => p.value) };
    let args: unknown, streams: readonly StreamValue[] = [], entity: bigint | undefined; const deadline = this.#deadline.valueAsNumber;
    try {
      if (!Number.isSafeInteger(deadline) || deadline < 1 || deadline > 60000) throw new ValueError("Deadline must be 1..60000 milliseconds.");
      if (world.schemas.declaration(target).kind === "behaviour") entity = this.#entityId();
      if (description.finite) args = parseValue(world, parameters, this.#arguments.value);
      else { const value = parseCallValue(world, parameters, this.#arguments.value); args = value.value; streams = value.streams; }
    } catch (error) { this.#say(`Input error: ${error instanceof Error ? error.message : String(error)}`, "input"); return; }
    const pending = new AbortController(); this.#pending = pending; this.#controls(); this.#clearStreams(); node("invoke-result").textContent = ""; this.#say("Calling native implementation…");
    const valid = (): boolean => epoch === this.#epoch && selected === this.#selection && this.#pending === pending;
    try {
      if (!description.finite) {
        const call = world.callable(target, entity === undefined ? undefined : world.entity(entity)).start(member.name, args as readonly unknown[], { signal: pending.signal, deadlineMs: deadline, timeoutMs: deadline + 2000 });
        const panel = new StreamPanel(world, call, valid), scope = await panel.open(streams), result = await call.result;
        if (!valid()) return;
        let displayFailed = false, arm: boolean | undefined;
        try {
          const value = formatCallValue(world, member.result ?? { kind: "tuple", value: [] }, result); panel.add(false, value.streams); node("invoke-result").textContent = value.text;
          arm = domainArm(world, member.result, result);
          this.#say(arm === false ? "Application result: error arm (method returned; stream scope may remain active)." : arm === true ? "Application result: ok arm (method returned; stream scope may remain active)." : "Method returned; stream scope may remain active.", arm === false ? "domain" : "success");
        } catch (error) { displayFailed = true; this.#say(`Method returned; result display failed. Canceling stream scope: ${error instanceof Error ? error.message : String(error)}`, "display"); void call.cancel(); }
        const reason = await scope.ended();
        if (valid() && reason === "completed" && !displayFailed) this.#say(arm === false ? "Application result: error arm (the stream invocation completed)." : arm === true ? "Application result: ok arm (the stream invocation completed)." : "Completed · stream invocation.", arm === false ? "domain" : "success");
        if (valid() && reason !== "completed" && !displayFailed) this.#say(`Stream invocation ended: ${reason}. No replay or resume.`, "canceled");
        return;
      }
      const result = await world.callable(target, entity === undefined ? undefined : world.entity(entity)).call(member.name, args as readonly unknown[], { signal: pending.signal, deadlineMs: deadline, timeoutMs: deadline + 2000 });
      if (!valid()) return;
      try {
        node("invoke-result").textContent = formatValue(world, member.result ?? { kind: "tuple", value: [] }, result);
        const arm = domainArm(world, member.result, result);
        this.#say(arm === false ? "Application result: error arm (the call completed)." : arm === true ? "Application result: ok arm." : member.result === null ? "Completed · no result." : "Completed · finite result.", arm === false ? "domain" : "success");
      } catch (error) { this.#say(`Call completed; result display failed: ${error instanceof Error ? error.message : String(error)}`, "display"); }
    } catch (error) {
      if (!valid()) return;
      if (error instanceof RemoteError) this.#say(`Framework failure (${error.code}): ${error.message}`, "framework");
      else if (error instanceof CancelledError) this.#say("Call canceled. Cancellation is cooperative; effects may already have occurred.", "canceled");
      else if (error instanceof TimeoutError) this.#say("Transport timeout. Outcome is uncertain; inspect state before retrying.", "transport");
      else if (error instanceof StreamError) this.#say(`Stream invocation ended: ${error.reason}. No replay or resume.`, "canceled");
      else this.#say(`Client failure: ${error instanceof Error ? error.message : String(error)}`, "client");
    } finally { if (valid()) { this.#pending = undefined; this.#controls(); } }
  }
}
