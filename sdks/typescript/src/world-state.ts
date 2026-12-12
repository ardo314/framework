/** Persistent instance diagnostics and cooperative lifecycle targets. */
import { textBytes } from "./cbor.js";
import type { Wire } from "./cbor.js";
import { array, check, uint } from "./protocol.js";
import { Behaviour, Entity } from "./values.js";
import type { Scope, ValueCodec } from "./values.js";
import type { Declaration } from "./schema.js";

export const WorldState = Object.freeze({ Inactive: 0, Running: 1, Paused: 2 } as const);
export type WorldState = typeof WorldState[keyof typeof WorldState];
export const LifecycleAction = Object.freeze({ Inspect: 0, Start: 1, Pause: 2, Stop: 3 } as const);
export type LifecycleAction = typeof LifecycleAction[keyof typeof LifecycleAction];
export const Availability = Object.freeze({ Unavailable: 1, Available: 2 } as const);
export type Availability = typeof Availability[keyof typeof Availability];
export const PluginState = Object.freeze({ Pending: 0, Ready: 1, Failed: 2 } as const);
export type PluginState = typeof PluginState[keyof typeof PluginState];
export interface LifecycleStatus { readonly scope: Scope; readonly state: WorldState; readonly generation: bigint; }
export interface LifecycleReport { readonly status: PluginState; readonly message: string; }
export interface BehaviourInstance { readonly address: Behaviour; readonly availability: Availability; }
export interface SingletonInstance { readonly scope: Scope; readonly typeId: string; readonly availability: Availability; }
export interface Instances {
  readonly scope: Scope;
  readonly behaviours: readonly BehaviourInstance[];
  readonly services: readonly SingletonInstance[];
  readonly systems: readonly SingletonInstance[];
  readonly reports: readonly LifecycleReport[];
}

export function lifecycleFields(body: Wire): { state: WorldState; generation: bigint } {
  const fields = array(body, 2);
  return { state: Number(uint(fields[0], 2n)) as WorldState, generation: uint(fields[1]) };
}
export function lifecycleResult(scope: Scope, body: Wire): LifecycleStatus {
  return Object.freeze({ scope, ...lifecycleFields(body) });
}

export function instanceResult(codec: ValueCodec, selected: Entity | undefined, body: Wire): Instances {
  const groups = array(body, 4), scope = codec.scope, kinds = new Map<string, Declaration["kind"]>();
  const declaration = (value: Wire | undefined, kind: Declaration["kind"]): string => {
    check(typeof value === "string");
    let actual = kinds.get(value);
    if (actual === undefined) { actual = codec.schemas.declaration(value).kind; kinds.set(value, actual); }
    check(actual === kind, "invalid instance declaration kind"); return value;
  };
  const availability = (value: Wire | undefined): Availability => Number(uint(value, 2n, true)) as Availability;
  const seen = new Set<string>();
  const behaviours = array(groups[0]).map(value => {
    const row = array(value, 3), id = uint(row[0], undefined, true), typeId = declaration(row[1], "behaviour");
    check(selected === undefined || selected.id === id, "invalid behaviour diagnostics context");
    const key = `${id}/${typeId}`; check(!seen.has(key), "duplicate behaviour diagnostics"); seen.add(key);
    return Object.freeze({ address: new Behaviour(new Entity(scope, id), typeId), availability: availability(row[2]) });
  });
  const singletons = (values: Wire | undefined, kind: "service" | "system"): readonly SingletonInstance[] => {
    const seen = new Set<string>();
    return Object.freeze(array(values).map(value => {
      const row = array(value, 2), typeId = declaration(row[0], kind);
      check(!seen.has(typeId), "duplicate singleton diagnostics"); seen.add(typeId);
      return Object.freeze({ scope, typeId, availability: availability(row[1]) });
    }));
  };
  const reports = array(groups[3]).map(value => {
    const row = array(value, 2), status = Number(uint(row[0], 2n)) as PluginState;
    check(typeof row[1] === "string"); const message = row[1];
    check(textBytes(message).length <= 4096 && (status === PluginState.Failed || message === ""), "invalid lifecycle report diagnostic");
    return Object.freeze({ status, message });
  });
  return Object.freeze({ scope, behaviours: Object.freeze(behaviours), services: singletons(groups[1], "service"),
    systems: singletons(groups[2], "system"), reports: Object.freeze(reports) });
}
