/** Browser schema workflows. Compilation and atomic installation stay in the runtime. */
import { RemoteError } from "@framework/world-sdk";
import type { SchemaSource, World } from "@framework/world-sdk";

function node<T extends HTMLElement>(id: string): T {
  const found = document.getElementById(id);
  if (!found) throw new Error(`Missing schema UI element: ${id}`);
  return found as T;
}
const MAX_SOURCES = 16, MAX_TEXT = 256 * 1024;
export class SchemaPanel {
  #world: World | undefined;
  #epoch = 0;
  #canInstall = false;
  #busy = false;
  #loading = false;
  #request: AbortController | undefined;
  #sources: readonly SchemaSource[] = [];
  #drafts: HTMLTextAreaElement[] = [];
  #changed: (world: World) => void;
  #packages = node<HTMLSelectElement>("source-package");
  #source = node<HTMLTextAreaElement>("source-text");
  #status = node("schema-status");

  constructor(changed: (world: World) => void) {
    this.#changed = changed;
    this.#packages.onchange = () => this.#showSource();
    node("source-refresh").onclick = () => { void this.load(); };
    node("schema-add").onclick = () => this.#addDraft("");
    node("source-draft").onclick = () => {
      if (!this.#canInstall || this.#busy) return;
      const empty = this.#drafts.find(d => !d.value.trim());
      if (empty) { empty.value = this.#source.value; this.#controls(); } else this.#addDraft(this.#source.value);
    };
    node("source-copy").onclick = async () => {
      const epoch = this.#epoch;
      try { await navigator.clipboard.writeText(this.#source.value); if (epoch === this.#epoch) this.#say("Source copied."); }
      catch { if (epoch === this.#epoch) { this.#source.focus(); this.#source.select(); this.#say("Clipboard unavailable. Source selected for manual copy."); } }
    };
    node("schema-install").onclick = () => { void this.#install(); };
  }
  bind(world: World | undefined, canInstall: boolean): void {
    this.#epoch++; this.#request?.abort(); this.#request = undefined;
    this.#world = world; this.#canInstall = canInstall; this.#busy = false; this.#loading = false;
    this.#sources = []; this.#packages.replaceChildren(); this.#source.value = "";
    node("source-fingerprint").textContent = ""; this.#drafts = []; node("schema-drafts").replaceChildren();
    node("schema-permission").textContent = canInstall ? "InstallSchema granted. Installs apply only to the selected world." : "Installation unavailable. Reconnect with Allow schema installation and a credential granting InstallSchema.";
    this.#say(""); this.#addDraft(""); this.#controls();
    if (world) void this.load();
  }
  #say(text: string, error = false): void { this.#status.textContent = text; this.#status.classList.toggle("error", error); }
  #controls(): void {
    const connected = !!this.#world, editable = connected && this.#canInstall && !this.#busy;
    node<HTMLButtonElement>("schema-add").disabled = !editable || this.#drafts.length >= MAX_SOURCES;
    node<HTMLButtonElement>("schema-install").disabled = !editable || !this.#drafts.length || this.#drafts.some(d => !d.value.trim());
    node<HTMLButtonElement>("source-refresh").disabled = !connected || this.#loading || this.#busy;
    this.#packages.disabled = !connected || !this.#sources.length;
    node<HTMLButtonElement>("source-copy").disabled = !connected || !this.#sources.length;
    node<HTMLButtonElement>("source-draft").disabled = !editable || !this.#sources.length || this.#drafts.length >= MAX_SOURCES;
    for (const draft of this.#drafts) draft.disabled = !editable;
    for (const button of node("schema-drafts").querySelectorAll<HTMLButtonElement>("button")) button.disabled = !editable;
  }
  #addDraft(text: string): void {
    if (this.#drafts.length >= MAX_SOURCES) return;
    const section = document.createElement("fieldset"), label = document.createElement("label"), draft = document.createElement("textarea"), remove = document.createElement("button");
    label.textContent = "Package source draft"; draft.className = "schema-draft"; draft.value = text; draft.maxLength = MAX_TEXT; draft.spellcheck = false;
    draft.oninput = () => this.#controls(); label.append(draft); remove.textContent = "Remove draft";
    remove.onclick = () => { this.#drafts = this.#drafts.filter(d => d !== draft); section.remove(); this.#controls(); };
    section.append(label, remove); node("schema-drafts").append(section); this.#drafts.push(draft); this.#controls();
  }
  #showSource(): void {
    const source = this.#sources.find(s => s.packageId === this.#packages.value);
    this.#source.value = source?.source ?? ""; node("source-fingerprint").textContent = source?.fingerprint ?? "";
  }
  async selectPackage(id: string): Promise<void> {
    const epoch = this.#epoch;
    if (!this.#sources.some(source => source.packageId === id) && !await this.load()) return;
    if (epoch !== this.#epoch || !this.#sources.some(source => source.packageId === id)) return;
    this.#packages.value = id; this.#showSource();
  }
  async load(): Promise<boolean> {
    const world = this.#world, epoch = this.#epoch; if (!world) return false;
    this.#request?.abort(); const request = new AbortController(); this.#request = request; this.#loading = true; this.#controls();
    const valid = (): boolean => epoch === this.#epoch && request === this.#request;
    try {
      const sources = await world.schemaSources({ signal: request.signal }); if (!valid()) return false;
      const selected = this.#packages.value; this.#sources = sources; this.#packages.replaceChildren();
      for (const source of sources) { const option = document.createElement("option"); option.value = source.packageId; option.textContent = source.packageId; this.#packages.append(option); }
      if (sources.some(s => s.packageId === selected)) this.#packages.value = selected;
      this.#showSource(); return true;
    } catch (error) { if (valid()) this.#say(`Cannot load sources: ${this.#error(error)}`, true); return false; }
    finally { if (valid()) { this.#loading = false; this.#controls(); } }
  }
  #error(error: unknown): string { return error instanceof RemoteError ? `Framework error (${error.code}): ${error.message}` : error instanceof Error ? error.message : String(error); }
  async #install(): Promise<void> {
    const world = this.#world, epoch = this.#epoch;
    if (!world || !this.#canInstall || this.#busy || !this.#drafts.length || this.#drafts.some(d => !d.value.trim())) return;
    const sources = this.#drafts.map(d => d.value); this.#busy = true; this.#controls();
    this.#say("Installing into the selected world…"); let installed = false;
    try {
      // Do not cancel or replay an already-sent mutation when the selection changes.
      await world.installSchemas(sources); installed = true; if (epoch !== this.#epoch) return;
      await world.refreshSchemas(); if (epoch !== this.#epoch) return;
      this.#changed(world); const loaded = await this.load(); if (epoch !== this.#epoch) return;
      if (loaded) this.#say(`Installed ${sources.length} package source(s). Reflection refreshed; drafts preserved.`);
      else this.#say(`Installation succeeded and reflection refreshed. ${this.#status.textContent} Drafts preserved; reload sources.`, true);
    } catch (error) {
      if (epoch === this.#epoch) this.#say(`${this.#error(error)} ${installed ? "Installation succeeded, but reflection refresh failed." : "Installation failed or is unconfirmed."} Drafts preserved. Reload sources before retrying.`, true);
    } finally { if (epoch === this.#epoch) { this.#busy = false; this.#controls(); } }
  }
}
