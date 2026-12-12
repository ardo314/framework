/** Bounded schema control inputs and metadata; IDL compilation stays in Rust tooling. */
import { textBytes, utf8 } from "./cbor.js";
import type { Limits, Wire } from "./cbor.js";
import { ValueError } from "./errors.js";
import { array, bytes, check } from "./protocol.js";
import { packageMetadata } from "./schema.js";
import type { ReflectionRow, Schemas } from "./schema.js";

export interface SchemaSource { readonly packageId: string; readonly fingerprint: string; readonly source: string; }
export function reflectionRows(body: Wire): ReflectionRow[] {
  return array(body).map(row => {
    const parts = array(row, 3); check(typeof parts[0] === "string" && typeof parts[1] === "string");
    return [parts[0], parts[1], bytes(parts[2])];
  });
}
export function installedPackages(schemas: Schemas): ReadonlyMap<string, string> {
  return new Map(schemas.packages.map(pkg => [pkg.package, schemas.fingerprint(pkg.package)]));
}
export function requireExtension(previous: Schemas, next: Schemas): void {
  const updated = installedPackages(next);
  for (const [id, fingerprint] of installedPackages(previous)) {
    if (updated.get(id) !== fingerprint) throw new ValueError("reflection removed or changed an installed package");
  }
}
export function installBody(sources: readonly string[], bound: Limits): Wire {
  if (!Array.isArray(sources) || sources.length < 1 || sources.length > Math.min(16, bound.maxArray))
    throw new ValueError("expected 1..16 schema source strings");
  const copy: string[] = []; let total = 0;
  for (const source of sources) {
    if (typeof source !== "string" || source.length > bound.maxString) throw new ValueError("invalid schema source string");
    let length: number;
    try { length = textBytes(source).length; } catch { throw new ValueError("invalid schema source Unicode"); }
    total += length;
    if (length > bound.maxString || total > bound.maxBytes) throw new ValueError("schema source byte limit");
    copy.push(source);
  }
  return [copy];
}
export function sourceResult(body: Wire, known: ReadonlyMap<string, string>, bound: Limits): readonly SchemaSource[] {
  const seen = new Set<string>(); let total = 0;
  const sources = array(body).map(value => {
    const row = array(value, 3), [packageId, fingerprint] = packageMetadata(row[0], row[1]), data = bytes(row[2]);
    check(!seen.has(packageId), "duplicate schema source package"); seen.add(packageId);
    check(!known.has(packageId) || known.get(packageId) === fingerprint, "schema source fingerprint mismatch");
    total += data.length; check(total <= bound.maxBytes, "schema source byte limit");
    return Object.freeze({ packageId, fingerprint, source: utf8(data) });
  });
  for (const id of known.keys()) check(seen.has(id), "missing schema source package");
  return Object.freeze(sources);
}
