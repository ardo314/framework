/** Core NATS adapter. Runtime sessions and correlation stay in the SDK client. */
import { wsconnect, headers } from "./nats-client.js";
import type { NatsConnection } from "./nats-client.js";
import { BusyError, ClosedError, ProtocolError, RemoteError } from "./errors.js";
import { decode } from "./cbor.js";
import { array, bytes } from "./protocol.js";

export class NatsSocket extends EventTarget {
  readyState = 0;
  binaryType = "arraybuffer";
  bufferedAmount = 0;
  #url: string; #max: number; #timeout: number;
  #connection: NatsConnection | undefined; #input = "";
  #sent = 0n; #received = 0n; #started = false;
  #bootstrap = new AbortController();
  #idleTimer: ReturnType<typeof setTimeout> | undefined;
  #idleTimeout = 0;
  #incoming: (ArrayBuffer | null)[] = []; #incomingBytes = 0; #scheduled = false;
  #delivery = new MessageChannel();
  constructor(url: string, max: number, timeout: number) {
    super(); this.#url = url; this.#max = max; this.#timeout = timeout;
    this.#delivery.port1.onmessage = () => {
      this.#scheduled = false;
      const data = this.#incoming.shift();
      if (data === null) { this.close(); return; }
      if (data !== undefined && this.readyState === 1) {
        this.#incomingBytes -= data.byteLength;
        this.dispatchEvent(new MessageEvent("message", { data }));
      }
      this.#schedule();
    };
    queueMicrotask(() => { if (this.readyState === 0) { this.readyState = 1; this.dispatchEvent(new Event("open")); } });
  }
  #schedule(): void {
    if (!this.#scheduled && this.#incoming.length && this.readyState === 1) { this.#scheduled = true; this.#delivery.port2.postMessage(null); }
  }
  #receive(data: Uint8Array | null): void {
    if (this.#incoming.length >= 128 || this.#incomingBytes + (data?.length ?? 0) > this.#max * 4) { this.close(); return; }
    this.#incoming.push(data === null ? null : new Uint8Array(data).buffer);
    this.#incomingBytes += data?.length ?? 0;
    // A task boundary lets correlated promise completions settle before the
    // next notification. NATS may call its subscription callback repeatedly
    // within one read; the SDK driver must observe ordered message delivery.
    this.#schedule();
  }
  send(raw: ArrayBuffer): void {
    if (this.readyState !== 1 || raw.byteLength > this.#max) throw new ClosedError("transport closed or payload limit exceeded");
    const data = new Uint8Array(raw);
    if (!this.#started) {
      this.#started = true; this.bufferedAmount = data.length;
      void this.#start(data).catch(error => { this.dispatchEvent(new CustomEvent("error", { detail: error instanceof RemoteError ? error : new ClosedError("NATS session setup failed") })); this.close(); }).finally(() => { this.bufferedAmount = 0; });
    } else this.#publish(data);
  }
  #publish(data: Uint8Array, control?: string): void {
    if (this.readyState !== 1 || !this.#connection || this.#connection.isClosed()) throw new ClosedError("NATS connection closed");
    if (this.bufferedAmount > this.#max - data.length) throw new BusyError("outgoing NATS byte limit");
    if (++this.#sent > 0xffffffffffffffffn) { this.close(); throw new ClosedError("transport sequence exhausted"); }
    const h = headers(); h.set("Framework-Sequence", String(this.#sent));
    if (control !== undefined) h.set("Framework-Control", control);
    this.bufferedAmount += data.length;
    try { this.#connection.publish(this.#input, data, { headers: h }); }
    catch (error) { this.bufferedAmount -= data.length; throw error; }
    const timer = setTimeout(() => this.close(), this.#timeout);
    void this.#connection.flush().catch(() => this.close()).finally(() => { clearTimeout(timer); this.bufferedAmount = Math.max(0, this.bufferedAmount - data.length); });
  }
  async #start(hello: Uint8Array): Promise<void> {
    const timer = setTimeout(() => this.#bootstrap.abort(), this.#timeout);
    let descriptor: Record<string, unknown>;
    try {
      const response = await fetch(this.#url, { method: "POST", body: new Uint8Array(hello).buffer,
        headers: { "content-type": "application/octet-stream" }, signal: this.#bootstrap.signal,
        redirect: "error", credentials: "omit", cache: "no-store", referrerPolicy: "no-referrer" });
      if (!response.body) throw new ClosedError("session bootstrap rejected");
      const reader = response.body.getReader(), parts: Uint8Array[] = []; let size = 0;
      try {
        while (true) {
          const part = await reader.read(); if (part.done) break;
          size += part.value.length; if (size > 8192) throw new ProtocolError("session descriptor exceeds limit");
          parts.push(part.value);
        }
      } finally { await reader.cancel(); }
      const data = new Uint8Array(size); let offset = 0;
      for (const part of parts) { data.set(part, offset); offset += part.length; }
      if (response.status !== 200) {
        if (response.status === 401) {
          const envelope = array(decode(data),6), fields = array(decode(bytes(envelope[5])),2);
          if (typeof fields[0] === "string" && typeof fields[1] === "string") throw new RemoteError(fields[0],fields[1]);
        }
        throw new ClosedError("session bootstrap rejected");
      }
      descriptor = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(data)) as Record<string, unknown>;
    } finally { clearTimeout(timer); }
    const route = typeof descriptor.input === "string" ? /^fw\.v2\.([0-9a-f]{48})\.in$/.exec(descriptor.input) : null;
    if (!route || descriptor.output !== `fw.v2.${route[1]}.out` || typeof descriptor.token !== "string" || typeof descriptor.browser_url !== "string")
      throw new ProtocolError("invalid session descriptor");
    if (typeof descriptor.idle_timeout_ms !== "number" || !Number.isSafeInteger(descriptor.idle_timeout_ms) || descriptor.idle_timeout_ms < 1 || descriptor.idle_timeout_ms > 10_800_000)
      throw new ProtocolError("invalid transport idle timeout");
    this.#idleTimeout = descriptor.idle_timeout_ms;
    const server = new URL(descriptor.browser_url);
    if (!["ws:", "wss:"].includes(server.protocol) || (this.#url.startsWith("https:") && server.protocol !== "wss:"))
      throw new ProtocolError("invalid broker endpoint");
    this.#input = descriptor.input as string;
    const nativeNode = (globalThis as { process?: { versions?: { node?: string } } }).process?.versions?.node;
    const connection = nativeNode
      ? await (await import("./nats-client-node.js")).connect({ servers: descriptor.url as string, token: descriptor.token, reconnect: false, timeout: this.#timeout })
      : await wsconnect({ servers: server.href, token: descriptor.token, reconnect: false, timeout: this.#timeout });
    this.#connection = connection;
    if (this.readyState !== 1) { await connection.close(); return; }
    void connection.closed().then(() => this.close());
    void (async () => { for await (const status of connection.status()) {
      if (status.type === "disconnect" || status.type === "error") { this.close(); break; }
    } })();
    connection.subscribe(descriptor.output as string, { callback: (error, message) => {
      if (error || message.data.length > this.#max || message.headers?.get("Framework-Sequence") !== String(this.#received + 1n)) { this.close(); return; }
      this.#received++;
      clearTimeout(this.#idleTimer); this.#idleTimer = setTimeout(() => this.close(), this.#idleTimeout);
      const control = message.headers?.get("Framework-Control");
      if (control === "ping") { if (message.data.length !== 8) { this.close(); return; } this.#publish(message.data, "pong"); return; }
      if (control) { this.#receive(null); return; }
      this.#receive(message.data);
    } });
    await connection.flush();
    this.bufferedAmount = 0;
    this.#publish(new Uint8Array(), "ready");
    this.#idleTimer = setTimeout(() => this.close(), this.#idleTimeout);
  }
  close(): void {
    if (this.readyState === 3) return;
    if (this.#connection && !this.#connection.isClosed()) {
      try { this.#publish(new Uint8Array(), "close"); } catch { /* Connection already failed. */ }
      void this.#connection.close();
    }
    this.readyState = 3; this.#bootstrap.abort(); this.dispatchEvent(new Event("close"));
    clearTimeout(this.#idleTimer);
    this.#incoming = []; this.#incomingBytes = 0;
    this.#delivery.port1.close(); this.#delivery.port2.close();
  }
}
