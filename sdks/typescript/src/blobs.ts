/** World-scoped immutable bytes, with bounded sequential uploads and verified reads. */
import type { RequestOptions, World } from "./client.js";
import { Blob } from "./values.js";
import { HttpError, ProtocolError, ValueError } from "./errors.js";
import { sessionFor } from "./session-control.js";
import { hex } from "./transfers.js";
import type { Transfers } from "./transfers.js";
import { Sha256 } from "./sha256.js";
const CHUNK = 65536, U64 = 1n << 64n;
export interface BlobUploadOptions extends RequestOptions { readonly length: bigint; readonly sha256: Uint8Array; }
export interface BlobRange { readonly data: Uint8Array; readonly offset: bigint; readonly total: bigint; }
function require(condition: unknown, message: string): asserts condition { if (!condition) throw new ValueError(message); }
function check(condition: unknown, message: string): asserts condition { if (!condition) throw new ProtocolError(message); }
function active(signal: AbortSignal): void { if (signal.aborted) throw signal.reason; }
function interrupt<T>(promise: Promise<T>, signal: AbortSignal): Promise<T> {
  active(signal);
  return new Promise((resolve, reject) => {
    const abort = (): void => reject(signal.reason); signal.addEventListener("abort", abort, { once: true });
    void promise.then(resolve, reject).finally(() => signal.removeEventListener("abort", abort));
  });
}
async function empty(response: Response, status: number): Promise<void> {
  try { if (response.status !== status) throw new HttpError(response.status, "blob operation rejected"); }
  finally { await response.body?.cancel(); }
}
async function body(response: Response, size: number, controller: AbortController): Promise<Uint8Array> {
  const length = response.headers.get("content-length"), encoding = response.headers.get("content-encoding");
  let reader: ReadableStreamDefaultReader<Uint8Array> | undefined;
  const cancel = (): void => { void reader?.cancel().catch(() => {}); };
  try {
    check(length !== null && /^[0-9]{1,20}$/.test(length) && BigInt(length) === BigInt(size), "blob HTTP length mismatch");
    check(encoding === null || encoding === "identity", "encoded blob response is unsupported");
    check(response.body !== null || size === 0, "missing blob body");
    if (!response.body) return new Uint8Array();
    reader = response.body.getReader(); controller.signal.addEventListener("abort", cancel, { once: true });
    const data = new Uint8Array(size); let count = 0;
    while (true) {
      active(controller.signal); const chunk = await reader.read(); active(controller.signal); if (chunk.done) break;
      check(chunk.value.length <= size - count, "blob body exceeds declared length"); data.set(chunk.value, count); count += chunk.value.length;
    }
    check(count === size, "truncated blob body"); return data;
  } finally {
    controller.signal.removeEventListener("abort", cancel);
    if (reader) { await reader.cancel().catch(() => {}); reader.releaseLock(); } else await response.body?.cancel();
  }
}
export class Blobs {
  #world: World;
  constructor(world: World) { this.#world = world; Object.freeze(this); }
  #http(): Transfers { return sessionFor(this.#world).blobHttp(); }
  #path(blob: Blob): string {
    require(blob instanceof Blob && blob.scope === this.#world.scope && blob.key.length === 32, "blob must be a SHA-256 reference from this world/session");
    return `/v1/blobs/${this.#world.scope.world}/${hex(blob.key)}`;
  }
  async upload(chunks: AsyncIterable<Uint8Array>, options: BlobUploadOptions): Promise<Blob> {
    const http = this.#http(), maximum = sessionFor(this.#world).maxBlobBytes;
    require(options !== null && typeof options === "object" && typeof options.length === "bigint" && options.length >= 0n && options.length <= maximum
      && options.sha256 instanceof Uint8Array && options.sha256.length === 32, "invalid blob length or SHA-256 digest");
    require(chunks !== null && chunks !== undefined && typeof chunks[Symbol.asyncIterator] === "function", "expected async blob chunks");
    const length = options.length, blob = new Blob(this.#world.scope, options.sha256), path = this.#path(blob) + "/uploads/" + hex(crypto.getRandomValues(new Uint8Array(24)));
    let staging = false;
    try {
      return await http.run(options, async controller => {
        staging = true; await empty(await http.request("POST", path, { "x-framework-blob-length": String(length) }, controller), 201);
        const iterator = chunks[Symbol.asyncIterator](), hash = new Sha256(); let count = 0n, ended = false;
        try {
          while (true) {
            active(controller.signal); const item = await interrupt(Promise.resolve(iterator.next()), controller.signal); if (item.done) { ended = true; break; }
            require(item.value instanceof Uint8Array && item.value.length <= CHUNK && BigInt(item.value.length) <= length - count, "blob chunks must be bytes of at most 64 KiB within declared length");
            const bytes = new Uint8Array(item.value); hash.update(bytes);
            if (bytes.length) await empty(await http.request("PUT", path, { "x-framework-offset": String(count), "content-type": "application/octet-stream" }, controller, bytes), 204);
            else await interrupt(new Promise<void>(resolve => setTimeout(resolve, 0)), controller.signal);
            count += BigInt(bytes.length);
          }
          require(count === length && hex(hash.finish()) === hex(blob.key), "blob upload length or integrity mismatch");
          active(controller.signal); await empty(await http.request("POST", path + "/finish", {}, controller), 201); staging = false; return blob;
        } finally {
          if (!ended) { try { void Promise.resolve(iterator.return?.()).catch(() => {}); } catch { /* Producer cleanup is cooperative. */ } }
        }
      });
    } catch (error) {
      if (staging) void http.run({}, async controller => { await empty(await http.request("DELETE", path, {}, controller), 204); }).catch(() => {});
      throw error;
    }
  }
  async uploadBytes(data: Uint8Array, options: RequestOptions = {}): Promise<Blob> {
    this.#http();
    require(data instanceof Uint8Array && BigInt(data.length) <= sessionFor(this.#world).maxBlobBytes, "invalid blob bytes");
    const hash = new Sha256(); hash.update(data);
    async function* chunks(): AsyncGenerator<Uint8Array> { for (let offset = 0; offset < data.length; offset += CHUNK) yield data.subarray(offset, offset + CHUNK); }
    return await this.upload(chunks(), { ...options, length: BigInt(data.length), sha256: hash.finish() });
  }
  async readRange(blob: Blob, offset: bigint, length = CHUNK, options: RequestOptions = {}): Promise<BlobRange> {
    const http = this.#http(), path = this.#path(blob);
    require(typeof offset === "bigint" && offset >= 0n && offset < U64 && Number.isSafeInteger(length) && length > 0 && length <= CHUNK && offset + BigInt(length) <= U64, "invalid blob range");
    return await http.run(options, async controller => {
      const response = await http.request("GET", path, { range: `bytes=${offset}-${offset + BigInt(length) - 1n}` }, controller);
      try {
        if (response.status !== 206) throw new HttpError(response.status, "blob range rejected");
        check(response.headers.get("x-framework-sha256") === hex(blob.key), "blob digest context mismatch");
        const fields = /^bytes ([0-9]{1,20})-([0-9]{1,20})\/([0-9]{1,20})$/.exec(response.headers.get("content-range") ?? "");
        check(fields, "invalid blob content range"); const start = BigInt(fields[1]!), end = BigInt(fields[2]!), total = BigInt(fields[3]!);
        check(start === offset && total > 0n && total <= sessionFor(this.#world).maxBlobBytes && end >= start && end < total
          && end === (offset + BigInt(length) < total ? offset + BigInt(length) : total) - 1n, "blob range mismatch or size limit");
        const data = await body(response, Number(end - start + 1n), controller); return Object.freeze({ data, offset, total });
      } finally { if (!response.body?.locked) await response.body?.cancel(); }
    });
  }
  async *read(blob: Blob, options: RequestOptions = {}): AsyncGenerator<Uint8Array> {
    const http = this.#http(), path = this.#path(blob), hash = new Sha256(); let offset = 0n, total: bigint | undefined;
    while (total === undefined || offset < total) {
      let range: BlobRange;
      try { range = await this.readRange(blob, offset, CHUNK, options); }
      catch (error) {
        if (!(error instanceof HttpError) || error.status !== 416 || offset !== 0n) throw error;
        await http.run(options, async controller => {
          const response = await http.request("GET", path, {}, controller);
          try {
            if (response.status !== 200) throw new HttpError(response.status, "empty blob read rejected");
            check(response.headers.get("x-framework-sha256") === hex(blob.key), "empty blob digest mismatch"); await body(response, 0, controller);
          } finally { if (!response.body?.locked) await response.body?.cancel(); }
        }); break;
      }
      check(total === undefined || total === range.total, "immutable blob length changed"); total = range.total;
      hash.update(range.data); offset += BigInt(range.data.length); yield range.data;
    }
    check(hex(hash.finish()) === hex(blob.key), "blob integrity mismatch");
  }
}
