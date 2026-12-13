// Compiled against the installed package's exports and declaration files.
import { Client, Capability, HttpError, LifecycleAction, Named, Presence, Schemas, Scope, Some, ValueCodec, WorldState } from "@framework/world-sdk";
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

declare const runtimeUrl: string, credential: string;
const client = await Client.connect(runtimeUrl, credential, { capabilities: [Capability.Read, Capability.Write], maxPending: 4 });
const world = await client.world(1n), entity = await world.createEntity();
const snapshot = await world.getComponent(entity, "test:sdk@1.0.0/counter");
await world.setComponent(entity, "test:sdk@1.0.0/counter", { value: 1n }, snapshot.revision);
await world.removeComponent(entity, "test:sdk@1.0.0/counter", snapshot.revision, { signal: new AbortController().signal });
// @ts-expect-error authorized world handles are bigint
await client.world(1);
// @ts-expect-error component revisions must come from a read
await world.setComponent(entity, "test:sdk@1.0.0/counter", { value: 1n }, new Uint8Array());
client.close();

const query = await world.query({ filter: { all: [Presence.component("test:sdk@1.0.0/counter")], entities: [entity] },
  project: ["test:sdk@1.0.0/counter"], related: [{ path: [{ typeId: "test:typescript-world@1.0.0/parent", incoming: true }] }] });
const cell: Record<string, unknown> | null = query.rows[0]!.components[0]!;
const changed: boolean = await world.addRelationship(entity, "test:typescript-world@1.0.0/parent", entity);
const edges = await world.relationships({ timeoutMs: 100 });
// @ts-expect-error projections contain component identities
await world.query({ project: [entity] });
// @ts-expect-error entity restrictions must carry world-scoped references
await world.query({ filter: { entities: [1n] } });
// @ts-expect-error presence kinds exclude singleton services
await world.query({ filter: { all: [{ kind: "service", typeId: "test:sdk@1.0.0/worker" }] } });
// @ts-expect-error relationship direction is boolean
await world.query({ related: [{ path: [{ typeId: "test:typescript-world@1.0.0/parent", incoming: 1 }] }] });
// @ts-expect-error result containers are readonly
query.rows.push(query.rows[0]!);
// @ts-expect-error relationship rows are readonly
edges[0]!.source = entity;
void [cell, changed];

await world.attachBehaviour(entity, "test:typescript-world@1.0.0/marker");
await world.declareService("test:typescript-world@1.0.0/singleton");
await world.declareSystem("test:typescript-world@1.0.0/processing");
const diagnostics = await world.instances(entity), lifecycle = await world.lifecycle(LifecycleAction.Start);
const generation: bigint = lifecycle.generation;
const running: boolean = lifecycle.state === WorldState.Running;
// @ts-expect-error lifecycle actions form a closed numeric enum
await world.lifecycle(4);
// @ts-expect-error entity inspection requires a scoped reference
await world.instances(1n);
// @ts-expect-error snapshots and diagnostic rows are readonly
diagnostics.reports[0]!.message = "changed";
// @ts-expect-error lifecycle snapshots are readonly
lifecycle.generation = 1n;
void [generation, running];

await world.installSchemas(["package test:consumer@1.0.0; component value { count: u64 }"]);
const refreshed: Schemas = await world.refreshSchemas({ timeoutMs: 100 });
const sources = await world.schemaSources();
const source: string = sources[0]!.source;
// @ts-expect-error installation accepts source strings
await world.installSchemas([new Uint8Array()]);
// @ts-expect-error refreshed metadata remains readonly
world.schemas = refreshed;
// @ts-expect-error returned compiler sources are readonly
sources[0]!.source = "changed";
void source;

const inlineOnly = await Client.connect(runtimeUrl, credential, { httpTransfers: false, maxBulkBytes: 64 * 1024 * 1024, maxTransfers: 4 });
inlineOnly.close();
const httpFailure = new HttpError(413, "HTTP upload rejected");
const status: number = httpFailure.status;
// @ts-expect-error HTTP transfer negotiation uses a boolean
await Client.connect(runtimeUrl, credential, { httpTransfers: "yes" });
// @ts-expect-error HTTP transfer status is readonly
httpFailure.status = 200;
void status;

async function* blobChunks(): AsyncGenerator<Uint8Array> { yield new Uint8Array(32); }
const content = await world.blobs.upload(blobChunks(), { length: 32n, sha256: new Uint8Array(32) });
const range = await world.blobs.readRange(content, 0n, 32);
const blobTotal: bigint = range.total;
const blobData: Uint8Array = range.data;
for await (const chunk of world.blobs.read(content)) { const data: Uint8Array = chunk; void data; }
// @ts-expect-error blob lengths preserve u64 integer precision
await world.blobs.upload(blobChunks(), { length: 32, sha256: new Uint8Array(32) });
// @ts-expect-error blob range offsets use bigint
await world.blobs.readRange(content, 0);
// @ts-expect-error blob limits preserve u64 precision
await Client.connect(runtimeUrl, credential, { maxBlobBytes: 123 });
void [blobTotal, blobData];
