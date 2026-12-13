/** Base SDK boundary failure. */
export class FrameworkError extends Error {
  constructor(message: string) { super(message); this.name = new.target.name; }
}
/** Malformed or oversized wire bytes. */
export class ProtocolError extends FrameworkError {}
/** A value, reference or reflection artifact does not match its contract. */
export class ValueError extends FrameworkError {}
/** The connection ended; requests are never replayed. */
export class ClosedError extends FrameworkError {}
/** Bounded request admission is full, including abandoned requests awaiting replies. */
export class BusyError extends FrameworkError {}
export class TimeoutError extends FrameworkError {}
export class CancelledError extends FrameworkError {}
/** A correlated framework failure, distinct from application result values. */
export class RemoteError extends FrameworkError {
  readonly code: string;
  constructor(code: string, message: string) { super(message); this.code = code; }
}

/** HTTP status is exposed without server bodies, credentials or URLs. Zero means transport failure. */
export class HttpError extends FrameworkError {
  constructor(readonly status: number, message: string) { super(message); }
}
