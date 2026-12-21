/** Metadata-only, world-scoped keyset browsing. */
import { textBytes } from "./cbor.js";
import type { Wire } from "./cbor.js";
import { ValueError } from "./errors.js";
import { array, check, uint } from "./protocol.js";
import { Entity } from "./values.js";
import type { Scope, ValueCodec } from "./values.js";

const kinds = ["entity", "behaviour", "service", "system", "component", "report"] as const;
export type BrowseKind = typeof kinds[number];
export interface BrowseKey { readonly id: bigint; readonly typeId: string; }
export interface BrowseRequest { readonly kind: BrowseKind; readonly entity?: Entity; readonly search?: string; readonly after?: BrowseKey; readonly limit?: number; }
export interface BrowseRow extends BrowseKey { readonly status: number; readonly message: string; }
export interface BrowsePage { readonly scope: Scope; readonly exists: boolean; readonly rows: readonly BrowseRow[]; readonly next: BrowseKey | null; }
interface Plan { readonly body: Wire; readonly kind: BrowseKind; readonly entity: bigint | undefined; readonly after: BrowseKey | undefined; readonly search: string; readonly limit: number; }
const lower = (value: string): string => value.replace(/[A-Z]/g, c => c.toLowerCase());
function validKey(kind: BrowseKind, entity: bigint | undefined, key: BrowseKey): boolean {
  if (typeof key.id !== "bigint" || key.id < 0n || key.id >= 1n << 64n || typeof key.typeId !== "string") return false;
  if (kind === "entity" || kind === "report") return key.id > 0n && key.typeId === "";
  if (kind === "service" || kind === "system") return key.id === 0n && key.typeId !== "";
  return key.id > 0n && key.typeId !== "" && (entity === undefined || key.id === entity);
}
function compare(a: BrowseKey, b: BrowseKey): number { return a.id < b.id ? -1 : a.id > b.id ? 1 : a.typeId < b.typeId ? -1 : a.typeId > b.typeId ? 1 : 0; }
export function browsePlan(codec: ValueCodec, request: BrowseRequest): Plan {
  const { kind, entity, after } = request, search = request.search ?? "", limit = request.limit ?? 100;
  if (!kinds.includes(kind) || (kind === "component" && entity === undefined) ||
    (entity !== undefined && (!(entity instanceof Entity) || entity.scope !== codec.scope || !["component", "behaviour"].includes(kind))) ||
    typeof search !== "string" || textBytes(search).length > 256 || !Number.isInteger(limit) || limit < 1 || limit > 128 ||
    (after !== undefined && !validKey(kind, entity?.id, after))) throw new ValueError("invalid browse request");
  const key = after === undefined ? undefined : { id: after.id, typeId: after.typeId };
  return { kind, entity: entity?.id, search: lower(search), after: key, limit, body: [BigInt(kinds.indexOf(kind)), entity ? [entity.id] : [], search, key ? [[key.id, key.typeId]] : [], BigInt(limit)] };
}
export function browseResult(codec: ValueCodec, plan: Plan, body: Wire): BrowsePage {
  const fields = array(body, 3), exists = fields[0]; check(typeof exists === "boolean" && (exists || plan.entity !== undefined));
  const key = (id: Wire | undefined, type: Wire | undefined): BrowseKey => {
    check(typeof type === "string"); const result = { id: uint(id), typeId: type }; check(validKey(plan.kind, plan.entity, result)); return Object.freeze(result);
  };
  let previous = plan.after;
  const rows = array(fields[1]).map(value => {
    const row = array(value, 4), identity = key(row[0], row[1]), status = Number(uint(row[2], 2n));
    check(previous === undefined || compare(identity, previous) > 0, "browse rows must be strictly ordered"); previous = identity;
    check(typeof row[3] === "string"); const message = row[3];
    if (identity.typeId) check(codec.schemas.declaration(identity.typeId).kind === plan.kind);
    if (plan.kind === "report") check(textBytes(message).length <= 4096 && (status === 2 || message === ""));
    else check(message === "" && (["entity", "component"].includes(plan.kind) ? status === 0 : status === 1 || status === 2));
    const searchable = plan.kind === "entity" ? identity.id.toString() : plan.kind === "report" ? message : identity.typeId;
    check(lower(searchable).includes(plan.search));
    return Object.freeze({ ...identity, status, message });
  });
  const continuation = array(fields[2]); check(continuation.length <= 1);
  const nextFields = continuation.length ? array(continuation[0], 2) : undefined;
  const next = nextFields ? key(nextFields[0], nextFields[1]) : null;
  check(rows.length <= plan.limit && (exists || (!rows.length && next === null)));
  if (next) check((!plan.after || compare(next, plan.after) > 0) && (!previous || compare(next, previous) >= 0), "non-progressing browse continuation");
  return Object.freeze({ scope: codec.scope, exists, rows: Object.freeze(rows), next });
}
