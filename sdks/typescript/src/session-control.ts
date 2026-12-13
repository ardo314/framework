/** Internal bridge for the Node execution entry point; not a package export. */
import type { Wire } from "./cbor.js";
import type { RequestOptions, World } from "./client.js";
import { ValueError } from "./errors.js";
import type { Observations } from "./subscriptions.js";
import type { ValueCodec } from "./values.js";
import type { Transfers } from "./transfers.js";
import type { Streams } from "./streams.js";
export type ReplyValidator = (body: Wire, active: () => void, id: bigint) => void | Promise<void>;
export interface ExecutionDriver {
  reserve(id: bigint, world: bigint): AbortSignal;
  discard(id: bigint, world: bigint): void;
  dispatch(id: bigint, world: bigint, body: Wire, reserved?: boolean): void;
  cancel(world: bigint, body: Wire): void;
  close(): void;
}
export interface SessionControl {
  readonly observations: Observations;
  readonly streams: Streams;
  readonly closed: boolean;
  readonly capabilities: readonly number[];
  readonly maxBlobBytes: bigint;
  blobHttp(): Transfers;
  callCodec(codec: ValueCodec): ValueCodec;
  setExecution(driver: ExecutionDriver): void;
  close(): void;
  respond(id: bigint, world: bigint, kind: 1 | 2, body: Wire, options?: RequestOptions): Promise<void>;
  request(world: bigint, operation: number, body: Wire, options?: RequestOptions, validate?: ReplyValidator,
    control?: boolean | "stream", abandon?: (id: bigint) => void, sent?: (id: bigint) => void): Promise<Wire>;
}
const sessions = new WeakMap<World, SessionControl>();
export function attachSession(world: World, session: SessionControl): void { sessions.set(world, session); }
export function sessionFor(world: World): SessionControl {
  const session = sessions.get(world); if (!session) throw new ValueError("expected a live SDK World view"); return session;
}
