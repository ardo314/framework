// Independent fixture encoder/structural decoder; this is not the TypeScript SDK.
// Node 24 runs this TypeScript directly, without dependencies or compilation output.
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";

type Wire = { tag: string; value: bigint | boolean | string | Buffer | Wire[] };
type FixtureNode = Record<string, any>;
const fixtures = JSON.parse(readFileSync(new URL("./vectors.json", import.meta.url), "utf8"));

function wire(node: FixtureNode, definition: any = undefined, packed = false): Wire {
  const [tag, value] = Object.entries(node)[0];
  if (tag === "named") return wire(value.value, fixtures.definitions[value.id]);
  if (/^[us](8|16|32|64)$/.test(tag) || tag === "entity") {
    const number = BigInt(value);
    if (tag !== "entity") {
      const width = BigInt(tag.slice(1));
      const lower = tag[0] === "u" ? 0n : -(1n << (width - 1n));
      const upper = tag[0] === "u" ? (1n << width) - 1n : (1n << (width - 1n)) - 1n;
      assert(number >= lower && number <= upper);
    }
    return { tag: number >= 0n ? "uint" : "negative", value: number >= 0n ? number : -1n - number };
  }
  if (tag === "f32" || tag === "f64") {
    let bits = Buffer.from(value, "hex");
    const number = tag === "f32" ? bits.readFloatBE() : bits.readDoubleBE();
    if (Number.isNaN(number)) bits = Buffer.from(tag === "f32" ? "7fc00000" : "7ff8000000000000", "hex");
    return { tag, value: bits };
  }
  if (tag === "bool") return { tag, value };
  if (["char", "string", "service"].includes(tag)) {
    if (tag === "char") {
      assert.equal(Array.from(value).length, 1);
      const scalar = value.codePointAt(0);
      assert(scalar < 0xd800 || scalar > 0xdfff);
    }
    return { tag: "text", value };
  }
  if (["bytes", "blob"].includes(tag)) return { tag: "bytes", value: Buffer.from(value, "hex") };
  if (tag === "list" && packed) return { tag: "bytes", value: Buffer.from(value.map((v: FixtureNode) => Number(v.u8))) };
  if (["list", "tuple"].includes(tag)) return { tag: "array", value: value.map((v: FixtureNode) => wire(v)) };
  if (tag === "option") return { tag: "array", value: value === null ? [] : [wire(value)] };
  if (tag === "result" || tag === "variant") {
    const index = tag === "result" ? (value.ok ? 0 : 1) : definition.variant.indexOf(value.case);
    return { tag: "array", value: [{ tag: "uint", value: BigInt(index) }, ...(value.payload === null ? [] : [wire(value.payload)])] };
  }
  if (tag === "enum") return { tag: "uint", value: BigInt(definition.enum.indexOf(value)) };
  if (tag === "flags") return { tag: "array", value: value.map((v: string) => definition.flags.indexOf(v)).sort((a: number, b: number) => a - b).map((i: number) => ({ tag: "uint", value: BigInt(i) })) };
  if (tag === "record") return { tag: "array", value: definition.record.map((name: string) => wire(value[name])) };
  if (tag === "behaviour") return { tag: "array", value: [{ tag: "uint", value: BigInt(value.entity) }, { tag: "text", value: value.type }] };
  throw Error(`unknown fixture node ${tag}`);
}

function header(major: number, value: bigint): Buffer {
  if (value < 24n) return Buffer.from([(major << 5) | Number(value)]);
  for (const [additional, width] of [[24, 1], [25, 2], [26, 4], [27, 8]]) {
    if (value < 1n << BigInt(8 * width)) {
      const data = Buffer.alloc(1 + width);
      data[0] = (major << 5) | additional;
      for (let i = width; i > 0; i--) { data[i] = Number(value & 255n); value >>= 8n; }
      return data;
    }
  }
  throw Error("integer out of range");
}

function encode(node: Wire): Buffer {
  const { tag, value } = node;
  if (tag === "uint" || tag === "negative") return header(tag === "uint" ? 0 : 1, value as bigint);
  if (tag === "bool") return Buffer.from([value ? 0xf5 : 0xf4]);
  if (tag === "f32" || tag === "f64") return Buffer.concat([Buffer.from([tag === "f32" ? 0xfa : 0xfb]), value as Buffer]);
  if (tag === "text" || tag === "bytes") {
    const data = tag === "text" ? Buffer.from(value as string, "utf8") : value as Buffer;
    return Buffer.concat([header(tag === "text" ? 3 : 2, BigInt(data.length)), data]);
  }
  if (tag === "array") return Buffer.concat([header(4, BigInt((value as Wire[]).length)), ...(value as Wire[]).map(encode)]);
  throw Error(tag);
}

function decode(data: Buffer): Wire {
  let offset = 0;
  function take(length: number): Buffer {
    assert(length <= data.length - offset, "truncated input");
    const result = data.subarray(offset, offset + length); offset += length; return result;
  }
  function item(depth = 0): Wire {
    assert(depth <= 128);
    const first = take(1)[0];
    if (first === 0xf4 || first === 0xf5) return { tag: "bool", value: first === 0xf5 };
    if (first === 0xfa || first === 0xfb) return { tag: first === 0xfa ? "f32" : "f64", value: take(first === 0xfa ? 4 : 8) };
    const major = first >> 5, additional = first & 31;
    assert(major <= 4 && additional <= 27, "outside profile");
    let number = BigInt(additional);
    if (additional >= 24) {
      number = 0n;
      for (const byte of take(1 << (additional - 24))) number = (number << 8n) | BigInt(byte);
      assert(number >= [24n, 256n, 65536n, 4294967296n][additional - 24], "nonminimal");
    }
    // Keep integers as bigint even for small values; conversion to Number is
    // reserved for lengths after checking against the actual byte buffer.
    if (major === 0 || major === 1) return { tag: major === 0 ? "uint" : "negative", value: number };
    assert(number <= BigInt(data.length - offset), "truncated container");
    if (major === 2) return { tag: "bytes", value: take(Number(number)) };
    if (major === 3) return { tag: "text", value: new TextDecoder("utf-8", { fatal: true }).decode(take(Number(number))) };
    const children: Wire[] = [];
    for (let i = 0n; i < number; i++) children.push(item(depth + 1));
    return { tag: "array", value: children };
  }
  const result = item(); assert.equal(offset, data.length, "trailing bytes"); return result;
}

for (const vector of fixtures.vectors) {
  const expected = Buffer.from(vector.hex, "hex");
  const logical = wire(vector.value, undefined, vector.field === "bytes");
  assert.deepEqual(encode(logical), expected, vector.name);
  assert.deepEqual(decode(expected), logical, vector.name);
  if (["u64-value", "s64-value"].includes(vector.field)) assert.equal(typeof decode(expected).value, "bigint");
}
console.log(`TypeScript: ${fixtures.vectors.length} shared encoding vectors passed`);
