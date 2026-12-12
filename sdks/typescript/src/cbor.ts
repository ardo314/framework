/** Restricted CBOR primitives. Application semantics belong to ValueCodec. */
import { ProtocolError } from "./errors.js";

export interface Limits {
  readonly maxBytes: number;
  readonly maxDepth: number;
  readonly maxItems: number;
  readonly maxArray: number;
  readonly maxString: number;
}
export const DEFAULT_LIMITS: Limits = Object.freeze({
  maxBytes: 1024 * 1024, maxDepth: 32, maxItems: 32768, maxArray: 4096, maxString: 256 * 1024,
});
export function limits(options: Partial<Limits> = {}): Limits {
  const result = { ...DEFAULT_LIMITS, ...options };
  for (const [key, value] of Object.entries(result)) {
    if (!Number.isSafeInteger(value) || value < (key === "maxDepth" ? 0 : 1))
      throw new ProtocolError("invalid codec bounds");
  }
  if (result.maxDepth > 64 || result.maxBytes > 2 ** 31) throw new ProtocolError("invalid codec bounds");
  return Object.freeze(result);
}
export class Float {
  readonly width: 32 | 64;
  readonly value: number;
  constructor(width: 32 | 64, value: number) {
    if ((width !== 32 && width !== 64) || typeof value !== "number") throw new ProtocolError("invalid float");
    this.width = width; this.value = value; Object.freeze(this);
  }
}
export type Wire = boolean | bigint | string | Uint8Array | Float | Wire[];
const U64 = 1n << 64n;
export function textBytes(value: string): Uint8Array {
  if (/[\uD800-\uDFFF]/u.test(value)) throw new ProtocolError("invalid Unicode scalar");
  return new TextEncoder().encode(value);
}
export function utf8(data: Uint8Array): string {
  try { return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(data); }
  catch { throw new ProtocolError("invalid UTF-8"); }
}

export function encode(value: Wire, options: Partial<Limits> = {}): Uint8Array {
  const bound = limits(options);
  let output = new Uint8Array(Math.min(256, bound.maxBytes)), length = 0, items = 0;
  function put(data: Uint8Array): void {
    if (data.length > bound.maxBytes - length) throw new ProtocolError("encoded byte limit");
    if (length + data.length > output.length) {
      const next = new Uint8Array(Math.min(bound.maxBytes, Math.max(length + data.length, output.length * 2)));
      next.set(output); output = next;
    }
    output.set(data, length); length += data.length;
  }
  function head(major: number, number: bigint): void {
    if (number < 0n || number >= U64) throw new ProtocolError("CBOR integer overflow");
    if (number < 24n) { put(Uint8Array.of((major << 5) | Number(number))); return; }
    for (const width of [1, 2, 4, 8]) {
      if (number < 1n << BigInt(width * 8)) {
        const data = new Uint8Array(width + 1);
        data[0] = (major << 5) | (24 + Math.log2(width));
        for (let i = width; i > 0; i--) { data[i] = Number(number & 255n); number >>= 8n; }
        put(data); return;
      }
    }
  }
  function item(v: Wire, depth: number): void {
    if (depth > bound.maxDepth || ++items > bound.maxItems) throw new ProtocolError("codec depth/item limit");
    if (typeof v === "boolean") put(Uint8Array.of(v ? 0xf5 : 0xf4));
    else if (typeof v === "bigint") head(v >= 0n ? 0 : 1, v >= 0n ? v : -1n - v);
    else if (typeof v === "string") {
      if (v.length > bound.maxString) throw new ProtocolError("string limit");
      const data = textBytes(v);
      if (data.length > bound.maxString) throw new ProtocolError("string limit");
      head(3, BigInt(data.length)); put(data);
    } else if (v instanceof Uint8Array) { head(2, BigInt(v.length)); put(v); }
    else if (v instanceof Float) {
      const data = new Uint8Array(1 + v.width / 8), view = new DataView(data.buffer);
      data[0] = v.width === 32 ? 0xfa : 0xfb;
      if (v.width === 32) {
        if (Number.isFinite(v.value) && !Number.isFinite(Math.fround(v.value))) throw new ProtocolError("f32 overflow");
        view.setFloat32(1, v.value);
        if (Number.isNaN(v.value)) view.setUint32(1, 0x7fc00000);
      } else {
        view.setFloat64(1, v.value);
        if (Number.isNaN(v.value)) view.setBigUint64(1, 0x7ff8000000000000n);
      }
      put(data);
    } else if (Array.isArray(v)) {
      if (v.length > bound.maxArray) throw new ProtocolError("array limit");
      head(4, BigInt(v.length));
      for (const child of v) item(child, depth + 1);
    } else throw new ProtocolError("unsupported CBOR value");
  }
  item(value, 0); return output.slice(0, length);
}

export function decode(data: Uint8Array, options: Partial<Limits> = {}): Wire {
  const bound = limits(options);
  if (!(data instanceof Uint8Array) || data.length > bound.maxBytes) throw new ProtocolError("input byte limit");
  let offset = 0, items = 0;
  function take(size: number): Uint8Array {
    if (size > data.length - offset) throw new ProtocolError("truncated CBOR");
    const bytes = data.subarray(offset, offset + size); offset += size; return bytes;
  }
  function item(depth: number): Wire {
    if (depth > bound.maxDepth || ++items > bound.maxItems) throw new ProtocolError("codec depth/item limit");
    const first = take(1)[0]!;
    if (first === 0xf4 || first === 0xf5) return first === 0xf5;
    if (first === 0xfa || first === 0xfb) {
      const width = first === 0xfa ? 32 : 64, raw = take(width / 8);
      const view = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
      const number = width === 32 ? view.getFloat32(0) : view.getFloat64(0);
      if (Number.isNaN(number) && (width === 32 ? view.getUint32(0) !== 0x7fc00000 : view.getBigUint64(0) !== 0x7ff8000000000000n))
        throw new ProtocolError("noncanonical NaN");
      return new Float(width, number);
    }
    const major = first >> 5, tag = first & 31;
    if (major > 4 || tag > 27) throw new ProtocolError("outside CBOR profile");
    let number = BigInt(tag);
    if (tag >= 24) {
      number = 0n;
      for (const byte of take(1 << (tag - 24))) number = (number << 8n) | BigInt(byte);
      if (number < [24n, 256n, 65536n, 4294967296n][tag - 24]!) throw new ProtocolError("nonminimal CBOR header");
    }
    if (major === 0) return number;
    if (major === 1) return -1n - number;
    if (number > BigInt(data.length - offset)) throw new ProtocolError("truncated container");
    const size = Number(number);
    if (major === 2) return new Uint8Array(take(size));
    if (major === 3) {
      if (size > bound.maxString) throw new ProtocolError("string limit");
      return utf8(take(size));
    }
    if (size > bound.maxArray) throw new ProtocolError("array limit");
    const result: Wire[] = [];
    for (let i = 0; i < size; i++) result.push(item(depth + 1));
    return result;
  }
  const result = item(0);
  if (offset !== data.length) throw new ProtocolError("trailing CBOR bytes");
  return result;
}
