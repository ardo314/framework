/** Typed generated adapters over the same bounded dynamic stream transport. */
import { Bindings, Stream } from "./bindings.js";
import type { BehaviourContext, CallContext, ServiceContext } from "./invocation.js";
import { ValueError } from "./errors.js";
import type { StreamCall, StreamReceiver, StreamScope, StreamSender } from "./streams.js";
import type { World } from "./client.js";
import type { ValueCodec } from "./values.js";
export interface GeneratedStreamCallContext extends CallContext { readonly streams: GeneratedStreamScope; }
export interface StreamingBehaviourContext extends BehaviourContext { readonly streams: GeneratedStreamScope; }
export interface StreamingServiceContext extends ServiceContext { readonly streams: GeneratedStreamScope; }
export class GeneratedStreamCall<T> {
  readonly result: Promise<T>;
  #call: StreamCall; #bindings: Bindings;
  constructor(call: StreamCall, bindings: Bindings, convert: (value: unknown) => T) {
    this.#call = call; this.#bindings = bindings; this.result = call.result.then(convert);
    // Like dynamic calls, observing streams/cancellation alone must not create unhandled rejections.
    void this.result.catch(() => {}); Object.freeze(this);
  }
  async streams(): Promise<GeneratedStreamScope> { return new GeneratedStreamScope(await this.#call.streams(), this.#bindings); }
  cancel(): Promise<void> { return this.#call.cancel(); }
}
export class GeneratedStreamScope {
  #scope: StreamScope; #bindings: Bindings;
  constructor(scope: StreamScope, bindings: Bindings) { this.#scope = scope; this.#bindings = bindings; Object.freeze(this); }
  get world(): World { return this.#scope.world; }
  get reason(): string | undefined { return this.#scope.reason; }
  ended(): Promise<string> { return this.#scope.ended(); }
  cancel(): Promise<void> { return this.#scope.cancel(); }
  async sender<T>(stream: Stream<T>): Promise<GeneratedStreamSender<T>> {
    if (!(stream instanceof Stream)) throw new ValueError("expected a generated stream handle");
    return new GeneratedStreamSender(await this.#scope.sender(stream.id), this.#bindings, this.#scope.codec);
  }
  async receiver<T>(stream: Stream<T>): Promise<GeneratedStreamReceiver<T>> {
    if (!(stream instanceof Stream)) throw new ValueError("expected a generated stream handle");
    return new GeneratedStreamReceiver(await this.#scope.receiver(stream.id), this.#bindings, this.#scope.codec);
  }
}
export class GeneratedStreamSender<T> {
  #sender: StreamSender; #bindings: Bindings; #codec: ValueCodec;
  constructor(sender: StreamSender, bindings: Bindings, codec: ValueCodec) { this.#sender = sender; this.#bindings = bindings; this.#codec = codec; Object.freeze(this); }
  get id(): bigint { return this.#sender.id; }
  async send(value: T): Promise<void> { await this.#sender.send(this.#bindings.toCallValue(this.#sender.element, value, this.#codec)); }
  close(): Promise<void> { return this.#sender.close(); }
  fail(reason: string): Promise<void> { return this.#sender.fail(reason); }
  cancel(): Promise<void> { return this.#sender.cancel(); }
}
export class GeneratedStreamReceiver<T> implements AsyncIterableIterator<T> {
  #receiver: StreamReceiver; #bindings: Bindings; #codec: ValueCodec;
  constructor(receiver: StreamReceiver, bindings: Bindings, codec: ValueCodec) { this.#receiver = receiver; this.#bindings = bindings; this.#codec = codec; Object.freeze(this); }
  get id(): bigint { return this.#receiver.id; }
  [Symbol.asyncIterator](): AsyncIterableIterator<T> { return this; }
  async next(): Promise<IteratorResult<T>> {
    const result = await this.#receiver.next();
    if (result.done) return { done: true, value: undefined };
    try { return { done: false, value: this.#bindings.fromCallValue(this.#receiver.element, result.value, this.#codec) as T }; }
    catch (error) { void this.cancel().catch(() => {}); throw error; }
  }
  return(): Promise<IteratorResult<T>> { return this.#receiver.return() as Promise<IteratorResult<T>>; }
  cancel(): Promise<void> { return this.#receiver.cancel(); }
}
