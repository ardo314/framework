/** Bounded session-authenticated HTTP and finite invocation bodies; no retries or redirects. */
import type { Limits, Wire } from "./cbor.js";
import { decode, encode } from "./cbor.js";
import type { RequestOptions } from "./client.js";
import { BusyError, CancelledError, ClosedError, HttpError, ProtocolError, TimeoutError, ValueError } from "./errors.js";
import { array, bytes, check, uint } from "./protocol.js";
export const HTTP_PROFILE = "framework-value-cbor-v1+http-v1", BULK = 0x8000;
export const hex = (value: Uint8Array): string => Array.from(value, b => b.toString(16).padStart(2, "0")).join("");
async function digest(value: Uint8Array): Promise<string> { return hex(new Uint8Array(await crypto.subtle.digest("SHA-256", new Uint8Array(value).buffer))); }
export interface Prepared { readonly operation: number; readonly body: Uint8Array; readonly token: Uint8Array; }
export class Transfers {
  #base: string; #session: string; #timeout: number; #max: number; #capacity: number;
  #active = new Set<AbortController>(); #closed = false;
  constructor(url: string, session: Uint8Array, timeout: number, max: number, capacity: number) {
    const address = new URL(url); address.protocol = ["wss:", "https:"].includes(address.protocol) ? "https:" : "http:";
    this.#base = address.origin; this.#session = hex(session); this.#timeout = timeout; this.#max = max; this.#capacity = capacity;
  }
  close(): void { this.#closed = true; for (const controller of this.#active) controller.abort(new ClosedError("client closed")); }
  descriptor(value: Wire): { token: Uint8Array; size: number } {
    const fields = array(value, 2), token = bytes(fields[0]); check(token.length === 24, "invalid HTTP transfer token");
    return { token, size: Number(uint(fields[1], BigInt(this.#max), true)) };
  }
  async run<T>(options: RequestOptions, work: (controller: AbortController) => Promise<T>): Promise<T> {
    if (options.signal !== undefined && !(options.signal instanceof AbortSignal)) throw new ValueError("invalid abort signal");
    if (!Number.isSafeInteger(options.timeoutMs ?? this.#timeout) || (options.timeoutMs ?? this.#timeout) < 1 || (options.timeoutMs ?? this.#timeout) > 0x7fffffff) throw new ValueError("invalid request timeout");
    if (this.#closed) throw new ClosedError("client closed");
    if (options.signal?.aborted) throw new CancelledError("HTTP transfer cancelled");
    if (this.#active.size >= this.#capacity) throw new BusyError("HTTP transfer capacity exceeded");
    const controller = new AbortController(); this.#active.add(controller);
    const abort = (): void => controller.abort(new CancelledError("HTTP transfer cancelled"));
    options.signal?.addEventListener("abort", abort, { once: true });
    const timer = setTimeout(() => controller.abort(new TimeoutError("HTTP transfer timed out")), options.timeoutMs ?? this.#timeout);
    try { return await work(controller); }
    catch (error) {
      if (controller.signal.aborted) throw controller.signal.reason;
      if (error instanceof HttpError || error instanceof ProtocolError || error instanceof BusyError || error instanceof ValueError) throw error;
      throw new HttpError(0, "HTTP transfer failed; outcome may be unknown");
    } finally { clearTimeout(timer); options.signal?.removeEventListener("abort", abort); this.#active.delete(controller); }
  }
  #check(controller: AbortController): void { if (controller.signal.aborted) throw controller.signal.reason; }
  async request(method: string, path: string, headers: Record<string, string>, controller: AbortController, data?: Uint8Array): Promise<Response> {
    this.#check(controller);
    const response = await fetch(this.#base + path, {
      method, headers: { ...headers, "x-framework-session": this.#session },
      ...(data === undefined ? {} : { body: new Uint8Array(data).buffer }),
      signal: controller.signal, redirect: "error", credentials: "omit", cache: "no-store", referrerPolicy: "no-referrer",
    });
    this.#check(controller); return response;
  }
  async prepare(world: bigint, operation: number, kind: number, data: Uint8Array, options: RequestOptions): Promise<Prepared> {
    const token = crypto.getRandomValues(new Uint8Array(24)); let staged = false;
    try {
      return await this.run(options, async controller => {
        check(data.length > 0 && data.length <= this.#max, "HTTP body exceeds local limit");
        const hash = await digest(data); this.#check(controller);
        staged = true; // An interrupted PUT may already have reached the server.
        const response = await this.request("PUT", "/v1/transfers/" + hex(token), { "content-type": "application/octet-stream",
          "x-framework-sha256": hash, "x-framework-world": String(world), "x-framework-operation": String(operation), "x-framework-kind": String(kind) }, controller, data);
        try { if (response.status !== 201) throw new HttpError(response.status, "HTTP upload rejected"); }
        finally { await response.body?.cancel(); }
        this.#check(controller); return { operation: operation | BULK, body: encode([token, BigInt(data.length)]), token };
      });
    } catch (error) { if (staged) this.withdraw(token); throw error; }
  }
  withdraw(token: Uint8Array): void {
    // Cleanup has its own bounded lifetime; expiry handles unavailable capacity/transport.
    void this.run({}, async controller => {
      const response = await this.request("DELETE", "/v1/transfers/" + hex(token), {}, controller); await response.body?.cancel();
    }).catch(() => {});
  }
  async download(world: bigint, operation: number, kind: number, id: bigint, value: Wire, limits: Limits, options: RequestOptions): Promise<Wire> {
    const { token, size } = this.descriptor(value);
    return await this.run(options, async controller => {
      const response = await this.request("GET", "/v1/transfers/" + hex(token), { "x-framework-world": String(world), "x-framework-operation": String(operation),
        "x-framework-kind": String(kind), "x-framework-id": String(id) }, controller);
      let reader: ReadableStreamDefaultReader<Uint8Array> | undefined;
      const cancel = (): void => { void reader?.cancel().catch(() => {}); };
      try {
        if (response.status !== 200) throw new HttpError(response.status, "HTTP download rejected");
        const length = response.headers.get("content-length"), hash = response.headers.get("x-framework-sha256"), encoding = response.headers.get("content-encoding");
        check(length !== null && /^[0-9]{1,20}$/.test(length) && BigInt(length) === BigInt(size), "HTTP length mismatch");
        check(hash !== null && /^[0-9a-f]{64}$/.test(hash), "invalid HTTP digest");
        check(encoding === null || encoding === "identity", "encoded HTTP response is unsupported");
        check(response.body !== null, "missing HTTP body"); reader = response.body.getReader();
        controller.signal.addEventListener("abort", cancel, { once: true });
        const data = new Uint8Array(size); let offset = 0;
        while (true) {
          this.#check(controller); const part = await reader.read(); this.#check(controller); if (part.done) break;
          check(part.value.length <= size - offset, "HTTP body exceeds declared length"); data.set(part.value, offset); offset += part.value.length;
        }
        check(offset === size, "truncated HTTP body");
        const actual = await digest(data); this.#check(controller); check(actual === hash, "HTTP transfer integrity mismatch");
        return decode(data, limits);
      } finally {
        controller.signal.removeEventListener("abort", cancel);
        if (reader) { await reader.cancel().catch(() => {}); reader.releaseLock(); } else await response.body?.cancel();
      }
    });
  }
}
