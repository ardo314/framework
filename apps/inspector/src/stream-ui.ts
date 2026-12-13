/** One invocation's explicitly driven channels. The public SDK owns credit and lifetime. */
import { StreamError, ValueError } from "@framework/world-sdk";
import type { StreamCall, StreamReceiver, StreamScope, StreamSender, StreamValue, World } from "@framework/world-sdk";
import { formatCallValue, parseCallValue, TEXT_LIMIT } from "./values.js";

interface Channel { input: boolean; declaration: StreamValue; row: HTMLElement; status: HTMLElement; busy: boolean; done: boolean; sender?: StreamSender; receiver?: StreamReceiver; buttons: HTMLButtonElement[]; }
function node(id: string): HTMLElement { const found = document.getElementById(id); if (!found) throw new Error(`Missing stream UI: ${id}`); return found; }
export class StreamPanel {
  #world: World; #call: StreamCall; #scope: StreamScope | undefined; #valid: () => boolean;
  #channels = new Map<string, Channel>(); #log: HTMLElement; #status: HTMLElement; #sizes: number[] = []; #bytes = 0; #evicted = 0;
  #displayFailure = "";
  constructor(world: World, call: StreamCall, valid: () => boolean) {
    this.#world = world; this.#call = call; this.#valid = valid;
    this.#log = node("stream-log"); this.#status = node("stream-status");
    node("invoke-streams").hidden = false;
  }
  async open(streams: readonly StreamValue[]): Promise<StreamScope> {
    const scope = await this.#call.streams(); this.#scope = scope;
    if (this.#valid()) { this.#status.textContent = "Stream scope admitted. Send items or read explicitly; the deadline remains active after the method returns."; this.add(true, streams); }
    void scope.ended().then(reason => {
      if (!this.#valid()) return;
      this.#status.textContent = `${this.#displayFailure}Stream scope ended: ${reason}. No replay or resume.`;
      for (const channel of this.#channels.values()) this.#controls(channel);
    });
    return scope;
  }
  check(input: boolean, streams: readonly StreamValue[]): void {
    const keys = streams.map(s => `${input ? "input" : "output"}/${s.id}`);
    if (new Set(keys).size !== keys.length || keys.some(k => this.#channels.has(k)) || this.#channels.size + keys.length > 16) throw new ValueError("Duplicate/retired handle or 16-handle invocation limit.");
  }
  add(input: boolean, streams: readonly StreamValue[]): void {
    this.check(input, streams);
    for (const declaration of streams) {
      const row = document.createElement("fieldset"), title = document.createElement("legend"), status = document.createElement("p"), schema = document.createElement("pre");
      status.setAttribute("role", "status"); status.setAttribute("aria-live", "polite");
      row.dataset.direction = input ? "input" : "output"; row.dataset.handle = declaration.id.toString();
      title.textContent = `${input ? "Input" : "Output"} stream ${declaration.id}`; schema.textContent = JSON.stringify(declaration.element, null, 2); status.textContent = "Opening endpoint…"; row.append(title, schema, status);
      const channel: Channel = { input, declaration, row, status, busy: true, done: false, buttons: [] };
      this.#channels.set(`${input ? "input" : "output"}/${declaration.id}`, channel); node("stream-channels").append(row);
      if (input) {
        const label = document.createElement("label"), draft = document.createElement("textarea"), failureLabel = document.createElement("label"), failure = document.createElement("input");
        label.textContent = "Item JSON"; draft.maxLength = TEXT_LIMIT; draft.value = "null"; label.append(draft); row.append(label);
        this.#button(channel, "Send item", async () => {
          const item = parseCallValue(this.#world, declaration.element, draft.value); this.check(true, item.streams);
          await channel.sender!.send(item.value); if (this.#valid()) { this.add(true, item.streams); status.textContent = "Item accepted."; }
        });
        this.#button(channel, "Close input", async () => { await channel.sender!.close(); channel.done = true; status.textContent = "EOF sent."; });
        failureLabel.textContent = "Failure reason (at most 256 UTF-8 bytes)"; failure.maxLength = 256; failureLabel.append(failure); row.append(failureLabel);
        this.#button(channel, "Fail input", async () => { await channel.sender!.fail(failure.value); channel.done = true; status.textContent = "Failure sent."; });
      } else this.#button(channel, "Read next", async () => {
        const item = await channel.receiver!.next(); if (!this.#valid()) return;
        if (item.done) { channel.done = true; status.textContent = "EOF consumed."; return; }
        try {
          const value = formatCallValue(this.#world, declaration.element, item.value);
          const bytes = new TextEncoder().encode(value.text).length;
          if (bytes > 256 * 1024) throw new ValueError("Stream item exceeds the 256 KiB display limit.");
          this.add(false, value.streams);
          const entry = document.createElement("pre"); entry.textContent = `Output ${declaration.id}\n${value.text}`; this.#log.append(entry); this.#sizes.push(bytes); this.#bytes += bytes;
          while (this.#sizes.length > 100 || this.#bytes > 256 * 1024) { this.#bytes -= this.#sizes.shift()!; this.#log.firstElementChild?.remove(); this.#evicted++; }
          node("stream-count").textContent = `${this.#sizes.length} retained items · ${this.#evicted} older entries removed by display limits`;
          status.textContent = "Item consumed. Read next explicitly for another item.";
        } catch (error) { this.#displayFailure = `Item received but display failed; canceling invocation: ${error instanceof Error ? error.message : String(error)}. `; this.#status.textContent = this.#displayFailure; void this.#call.cancel(); throw error; }
      });
      this.#controls(channel);
      void this.#claim(channel);
    }
  }
  async #claim(channel: Channel): Promise<void> {
    try {
      if (channel.input) channel.sender = await this.#scope!.sender(channel.declaration.id);
      else channel.receiver = await this.#scope!.receiver(channel.declaration.id);
      if (this.#valid()) channel.status.textContent = "Ready.";
    } catch (error) { if (this.#valid()) { channel.status.textContent = String(error); channel.done = true; } }
    finally { if (this.#valid()) { channel.busy = false; this.#controls(channel); } }
  }
  #controls(channel: Channel): void { for (const button of channel.buttons) button.disabled = channel.busy || channel.done || !this.#valid() || this.#scope?.reason !== undefined; }
  #button(channel: Channel, text: string, action: () => Promise<void>): void {
    const button = document.createElement("button"); button.textContent = text; channel.buttons.push(button); channel.row.append(button);
    button.onclick = async () => {
      if (channel.busy || channel.done || !this.#valid() || this.#scope?.reason !== undefined) return;
      channel.busy = true; this.#controls(channel); channel.status.textContent = "Waiting for peer/credit…";
      try { await action(); }
      catch (error) { if (this.#valid()) { channel.status.textContent = error instanceof StreamError ? `Stream failure: ${error.reason}` : `Item error: ${error instanceof Error ? error.message : String(error)}`; if (error instanceof StreamError) channel.done = true; } }
      finally { if (this.#valid()) { channel.busy = false; this.#controls(channel); } }
    };
  }
}
