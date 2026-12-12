/** Internal checked envelope/operation primitives. */
import type { Wire } from "./cbor.js";
import { ProtocolError } from "./errors.js";

export const MAX_ID = (1n << 64n) - 1n;
export function check(condition: unknown, message = "malformed protocol reply"): asserts condition {
  if (!condition) throw new ProtocolError(message);
}
export function array(value: Wire | undefined, length?: number): Wire[] {
  check(Array.isArray(value) && (length === undefined || value.length === length)); return value;
}
export function uint(value: Wire | undefined, max = MAX_ID, nonzero = false): bigint {
  check(typeof value === "bigint" && value >= (nonzero ? 1n : 0n) && value <= max); return value;
}
export function bytes(value: Wire | undefined): Uint8Array { check(value instanceof Uint8Array); return value; }
