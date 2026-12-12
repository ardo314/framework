// Compiled against the installed package's exports and declaration files.
import { Named, Schemas, Scope, Some, ValueCodec } from "@framework/world-sdk";
import type { Declaration, Limits, ValueType } from "@framework/world-sdk";

declare const bundle: unknown;
const schemas = await Schemas.fromBundle(bundle);
const options: Partial<Limits> = { maxBytes: 1024 };
const codec = new ValueCodec(schemas, new Scope(1n), options);
const type: ValueType = { kind: "primitive", value: "u64" };
const encoded: Uint8Array = codec.encode(type, 9007199254740993n);
const decoded: unknown = codec.decode(type, encoded);
const nominal = new Named("t:e@1.0.0/types/count", 1n);
const optional = new Some(nominal);
const declaration: Declaration = schemas.declaration("t:e@1.0.0/vectors");
void [decoded, optional, declaration];

// @ts-expect-error exact primitive algebra rejects invented integer widths
const invalid: ValueType = { kind: "primitive", value: "u128" };
// @ts-expect-error world handles are lossless bigint values
new Scope(1);
void invalid;
