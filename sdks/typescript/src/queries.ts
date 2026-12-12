/** Finite structural query plans and detached, world-scoped result values. */
import type { Wire } from "./cbor.js";
import { ValueError } from "./errors.js";
import { array, bytes, check, uint } from "./protocol.js";
import { Entity, ValueCodec } from "./values.js";
import type { Declaration } from "./schema.js";

export interface Presence { readonly kind: "component" | "behaviour" | "interface"; readonly typeId: string; }
export const Presence = Object.freeze({
  component: (typeId: string): Presence => Object.freeze({ kind: "component", typeId }),
  behaviour: (typeId: string): Presence => Object.freeze({ kind: "behaviour", typeId }),
  interface: (typeId: string): Presence => Object.freeze({ kind: "interface", typeId }),
});
export interface EntityFilter {
  readonly all?: readonly Presence[];
  readonly any?: readonly Presence[];
  readonly none?: readonly Presence[];
  /** Omitted/null is unrestricted; an empty list matches no entities. */
  readonly entities?: readonly Entity[] | null;
}
export interface RelationshipStep { readonly typeId: string; readonly incoming?: boolean; }
export interface RelationshipMatch { readonly path: readonly RelationshipStep[]; readonly target?: EntityFilter; }
export interface Query {
  readonly filter?: EntityFilter;
  readonly project?: readonly string[];
  readonly related?: readonly RelationshipMatch[];
}
export interface ComponentColumn { readonly typeId: string; readonly fingerprint: string; }
export interface QueryRow { readonly entity: Entity; readonly components: readonly (Record<string, unknown> | null)[]; }
export interface QueryResult { readonly columns: readonly ComponentColumn[]; readonly rows: readonly QueryRow[]; }
export interface Relationship { readonly source: Entity; readonly typeId: string; readonly target: Entity; }

function require(condition: unknown, message = "invalid query plan"): asserts condition {
  if (!condition) throw new ValueError(message);
}
function object(value: unknown, keys: readonly string[]): void {
  require(value !== null && typeof value === "object" && Object.getPrototypeOf(value) === Object.prototype);
  require(Object.keys(value).every(key => keys.includes(key)), "unknown query field");
}
/** Snapshot all caller-owned plan objects before asynchronous I/O. */
export function queryPlan(codec: ValueCodec, query: Query): { body: Wire; columns: readonly ComponentColumn[] } {
  let work = codec.limits.maxItems;
  const take = (count = 1): void => { work -= count; require(work >= 0, "query plan work limit"); };
  const list = <T>(value: readonly T[]): readonly T[] => {
    require(Array.isArray(value) && value.length <= codec.limits.maxArray, "query array limit"); take(value.length + 1);
    for (let i = 0; i < value.length; i++) require(Object.hasOwn(value, i), "sparse query array");
    return value;
  };
  const kinds = new Map<string, Declaration["kind"]>();
  const declaration = (typeId: string, kind: Declaration["kind"]): string => {
    require(typeof typeId === "string" && typeId.length <= codec.limits.maxString);
    let actual = kinds.get(typeId);
    if (actual === undefined) { actual = codec.schemas.declaration(typeId).kind; kinds.set(typeId, actual); }
    require(actual === kind, `expected a ${kind} declaration`); return typeId;
  };
  const entity = (value: Entity): bigint => {
    require(value instanceof Entity && value.scope === codec.scope, "entity belongs to a different world/session"); return value.id;
  };
  const filter = (value: EntityFilter): Wire[] => {
    take(); object(value, ["all", "any", "none", "entities"]);
    const groups = [value.all, value.any, value.none].map(group => list(group === undefined ? [] : group).map(presence => {
      object(presence, ["kind", "typeId"]);
      require(["component", "behaviour", "interface"].includes(presence.kind));
      const id = declaration(presence.typeId, presence.kind);
      return [BigInt(["component", "behaviour", "interface"].indexOf(presence.kind)), id];
    }));
    return [...groups, value.entities == null ? [] : [list(value.entities).map(entity)]];
  };
  object(query, ["filter", "project", "related"]);
  const root = filter(query.filter === undefined ? {} : query.filter);
  const columns = list(query.project === undefined ? [] : query.project).map(typeId => {
    declaration(typeId, "component"); return Object.freeze({ typeId, fingerprint: codec.schemas.fingerprint(typeId) });
  });
  const paths = list(query.related === undefined ? [] : query.related).map(match => {
    object(match, ["path", "target"]); require(match.path?.length > 0, "a relationship path must contain at least one step");
    const steps = list(match.path).map(step => {
      object(step, ["typeId", "incoming"]);
      require(step.incoming === undefined || typeof step.incoming === "boolean", "invalid relationship direction");
      return [declaration(step.typeId, "relationship"), step.incoming ?? false];
    });
    return [steps, filter(match.target === undefined ? {} : match.target)];
  });
  return { body: [root, columns.map(column => [column.typeId, column.fingerprint]), paths], columns: Object.freeze(columns) };
}

/** Validate exact echoed columns and ordered unique roots before exposing any row. */
export function queryResult(codec: ValueCodec, columns: readonly ComponentColumn[], body: Wire): QueryResult {
  const fields = array(body, 2), echoed = array(fields[0], columns.length);
  echoed.forEach((value, index) => {
    const column = array(value, 2), expected = columns[index]!;
    check(column[0] === expected.typeId && column[1] === expected.fingerprint, "query projection correlation mismatch");
  });
  let previous = 0n;
  const rows = array(fields[1]).map(value => {
    const row = array(value, 2), id = uint(row[0]); check(id > previous, "query roots must be unique and ascending"); previous = id;
    const cells = array(row[1], columns.length).map((cell, index) => {
      const optional = array(cell); check(optional.length <= 1);
      return optional.length ? codec.decodeComponent(columns[index]!.typeId, bytes(optional[0])) : null;
    });
    return Object.freeze({ entity: new Entity(codec.scope, id), components: Object.freeze(cells) });
  });
  return Object.freeze({ columns, rows: Object.freeze(rows) });
}

export function relationshipResult(codec: ValueCodec, body: Wire): readonly Relationship[] {
  const seen = new Set<string>(), kinds = new Set<string>();
  const edges = array(body).map(value => {
    const row = array(value, 3), source = uint(row[0], undefined, true), target = uint(row[2], undefined, true);
    check(typeof row[1] === "string"); const typeId = row[1];
    if (!kinds.has(typeId)) { check(codec.schemas.declaration(typeId).kind === "relationship"); kinds.add(typeId); }
    const key = `${source}/${typeId}/${target}`; check(!seen.has(key), "duplicate relationship tuple"); seen.add(key);
    return Object.freeze({ source: new Entity(codec.scope, source), typeId, target: new Entity(codec.scope, target) });
  });
  return Object.freeze(edges);
}
