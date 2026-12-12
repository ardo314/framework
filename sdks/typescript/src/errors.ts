/** Base SDK boundary failure. */
export class FrameworkError extends Error {
  constructor(message: string) { super(message); this.name = new.target.name; }
}
/** Malformed or oversized wire bytes. */
export class ProtocolError extends FrameworkError {}
/** A value, reference or reflection artifact does not match its contract. */
export class ValueError extends FrameworkError {}
