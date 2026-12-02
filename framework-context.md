# Distributed World Framework — Architecture & Agent Handoff

Status: architecture exploration completed through iteration 6; formal specifications not yet written. This document consolidates the latest decisions, superseding earlier proposals (especially the C# runtime and provider abstraction).

## 1. Vision

Build a small, schema-driven, entity-centric application platform for extensible, inspectable, persistent and portable worlds. Independent plugins communicate through a common protocol and shared declarative schemas, not each other's source code or implementation packages. Generated SDK bindings give compile-time type safety where the language permits it and exact runtime type identification. The framework must support small and large data and method arguments/results (1 KB to 1 GB and beyond), streams, and small events. It must accommodate robotics, simulation, visualization, AI, sensor processing and other domains without embedding domain concepts in the core.

The world describes what exists; schemas describe what it means and how it can be used; execution implements functionality; the runtime manages state and routing. Keep these responsibilities independent.

## 2. Agreed requirements and decisions

### Deployment and technology

- Central authoritative runtime, initially on a single cluster node (workstation or industrial cell), with multiple independent plugin processes. No peer-to-peer or multi-node runtime initially.
- Runtime and framework tooling, including the schema compiler, are Rust. C# was explicitly removed from the framework/runtime; the latest discussion also dropped it from the initial SDK lineup. An independent C# SDK could be added later if desired.
- Standalone runtime application, not primarily an embeddable library. Internal modules/services may be replaceable by changing the runtime deployment; application plugins do not extend runtime internals.
- Native SDK targets: Rust, Python, TypeScript (Node.js). Browser TypeScript SDK for inspection, visualization and modification; not for registering executable implementations. Shared Node/browser TS core is desirable.
- WebSocket for the main bidirectional communication protocol; HTTP for large payloads. Binary envelope and application value encoding still need specification.
- No arbitrary architectural upper bound on plugins, entities or consumers; physical resource limits and configurable quotas are unavoidable. Optimize based on measurements.
- Cooperative environment: authorized participants may interact with entities and components. Fine-grained access control is not a first-version goal.

### World and composition

- Multiple independent worlds; each can be persisted, cloned, restored and moved to another runtime.
- Worlds are strictly isolated. Plugins can explicitly connect to multiple worlds and bridge them. No implicit cross-world references or calls.
- Central authoritative in-memory state store initially; runtime persists regularly. Storage backend and durability details not finalized.
- Entities intrinsically contain only identity. Names, descriptions, transforms etc. are ordinary components from independently developed schemas.
- Data components are explicit, nominally typed struct-like values. Exactly one component per concrete type per entity. Replace entire component values initially; no field-level patches.
- Support tuple reads of multiple component types in one request, and efficient batched access across entities. Consistency and atomicity details remain to be specified.
- Behaviours are concrete executable types attached to entities, at most one instance per concrete type per entity.
- Interfaces are abstract callable contracts. Interfaces may implement/extend other interfaces. Concrete behaviours and services can implement multiple interfaces and declare their own functions/events as well.
- Services are world-scoped singletons per concrete type. Systems are also singleton per concrete type per world.
- A query for an interface returns all matching concrete instances, including transitive interface inheritance. Consumers choose which concrete implementation to use. No automatic provider selection.
- No public provider abstraction: if hardware and simulated color sensors differ, define `hardware-color-sensor` and `simulated-color-sensor` as concrete behaviours implementing `color-sensor`, which itself implements `sensor`.
- Any authorized participant can attach concrete behaviours. Schema installation independently of running implementations is supported. An attachment should be possible from an installed schema even when the implementation is unavailable (working agreed direction).
- Types and execution registrations are world-scoped. The same concrete type can be available in one world and unavailable in another. Internal deduplication of immutable schema metadata is permissible.
- Plugin disconnect/crash does not delete entities, data or behaviour attachments. Functionality becomes unavailable; reconnecting and registering the same concrete type restores its availability. Apply the analogous model to services and systems.
- Behaviours are stateless functions receiving world/entity context on each call, not long-lived per-entity objects. Durable application state is ordinary world data. Plugins can hold transient resources (hardware connections, caches, GPU contexts), but runtime does not persist them.
- Behaviour/data dependencies are independent for now: no mandatory schema-declared component requirements. Implementations read needed components via SDK, including tuple reads.
- Systems are ECS-style processing, e.g. MovementSystem operating on Position and Velocity. Initially plugins manage their own scheduling and query/update world state; runtime-managed scheduling is later work. Systems should remain inspectable as world objects.
- A loaded world can be inactive, inspectable and editable without running executable functionality. Start/pause/stop details remain open.
- First-class typed relationship meta-model enables independent hierarchies, groupings, assemblies, dependencies and graph queries. Exact edge semantics remain open.
- Reactive queries and component/world change subscriptions are first-class. V1 queries are structural (presence/absence/types/interfaces/relationships), not arbitrary field predicates.
- Application events are declared on interfaces, behaviours and services. EntityCreated and similar runtime notifications are SDK/protocol features, not application IDL declarations.
- References to entities, behaviours and services are supported, including interface-typed callable references.
- Separate framework errors (unavailable, not found, timeout, etc.) from domain errors declared in IDL.
- Standard schema library developed independently of core, e.g. Name, geometry, transforms, units, asset contracts.
- Hard real-time is desired for selected workloads, not universally. Actual guarantees and execution architecture are future design work; no claim that ordinary WebSocket/Tokio/WASM execution is hard real-time.
- WASM is desirable for portable functionality and execution close to data, but not a new world primitive. Treat as a later execution backend for behaviours, systems and services.

## 3. Conceptual model and identities

| Object | Proposed address within a world | Meaning |
|---|---|---|
| Entity | EntityId | Identity only |
| Component | EntityId + ComponentTypeId | Typed current state |
| Behaviour | EntityId + ConcreteBehaviourTypeId | Entity-scoped executable attachment |
| Service | ConcreteServiceTypeId | World singleton capability |
| System | ConcreteSystemTypeId | World singleton processing |
| Relationship | SourceEntityId + RelationshipTypeId + TargetEntityId | Typed directed edge (provisional) |
| Interface | Qualified schema identity | Abstract callable contract |

All persisted addresses are world-local; a client handle should carry world context to prevent accidental cross-world use. A typed `behaviour-ref<sensor>` identifies a particular concrete behaviour implementing sensor, not an unresolved selector. A service reference works analogously. Keeping IDs local simplifies clones. Consider generation numbers internally to distinguish detach/re-attach and stale handles; not yet agreed.

Distinguish three states: schema installed, instance exists, implementation available. Persist the first two; execution registration is transient. Runtime internally maps a world/concrete type to an execution session/endpoint, but this is not a public provider identity.

## 4. IDL direction

Use a declarative, WIT-inspired IDL with explicit extensions. Preserve WIT conventions for packages, versions, imports, kebab-case identifiers, records, enums, variants, flags, primitive types, lists, tuples, option and result. Own the canonical schema IR and generate standard WIT where practical. The runtime world is not the same concept as a WIT `world` (imports/exports of a WASM component).

Illustrative syntax only; not valid standard WIT and not a finalized grammar:

```wit
package robotics:sensors@1.0.0;

interface types {
    record color {
        r: f32,
        g: f32,
        b: f32,
    }
    enum sensor-status { disabled, active, error }
    enum sensor-error { unavailable, read-failed }
}

interface sensor {
    use types.{sensor-status};
    enable: func();
    disable: func();
    status: func() -> sensor-status;
    status-changed: event<sensor-status>;
}

interface color-sensor implements sensor {
    use types.{color, sensor-error};
    read-color: func() -> result<color, sensor-error>;
    colors: func() -> stream<color>;
}

component simulated-color {
    use types.{color};
    value: color,
}

component sensor-configuration {
    enabled: bool,
    sampling-rate: f64,
}

behaviour simulated-color-sensor implements color-sensor;
behaviour hardware-color-sensor implements color-sensor {
    recalibrate: func();
}

interface asset-storage {
    store: func(content: blob) -> entity-ref;
    load: func(asset: entity-ref) -> blob;
    asset-created: event<entity-ref>;
}
service local-asset-service implements asset-storage;
system movement-system;
relationship transform-parent;
```

Additional proposed types: `entity-ref`, `behaviour-ref<T>`, `service-ref<T>`, `blob`, `stream<T>`. Persistent components should contain durable values/references, not live streams, futures or process-local handles. Methods can use stream types for client/server/bidirectional streaming; events should have small typed payloads. Syntax, async semantics, inheritance collision rules, import rules, reserved keywords and validation still need formal design.

Compiler pipeline: parse → resolve packages and dependencies → validate → canonical schema IR → emit installable schema artifact, reflection metadata and language-specific code. Generated code includes value types, serializers, type IDs, typed proxies and stateless implementation interfaces. SDK handles transport, sessions, routing, queries, errors, lifecycle. A dynamic reflection API must also work without code generation; generic inspector should not need rebuilding for new schemas.

Provisional identity strategy: qualified name + package version is nominal identity; canonical SHA-256 fingerprint detects conflicting definitions of the same identity, including dependencies. Exact canonicalization, dependency hashing and compatibility rules are unresolved. V1 proposal: exact version matching, reject conflicting same-version definitions, explicit migrations by plugins; no automatic compatibility. Versioned packages could coexist, with consequences for one-per-type semantics to specify.

## 5. SDK and execution examples

Illustrative Rust-style API, not finalized or compilable as written:

```rust
let world = runtime.open_world(world_id).await?;
let entity = world.create_entity().await?;
entity.set(Position { x: 0.0, y: 0.0, z: 0.0 }).await?;
let (position, velocity) = entity.get_components::<(Position, Velocity)>().await?;
entity.attach::<SimulatedColorSensor>().await?;
let sensors = entity.behaviours::<Sensor>().await?;
let storage = world.service::<LocalAssetService>().await?;

let query = Query::new().with::<Position>().with::<Velocity>().without::<Disabled>();
let rows = world.query(query).select::<(Position, Velocity)>().await?;
```

Stateless implementation functions receive `BehaviourContext` (world, entity, concrete type, invocation context); service/system contexts omit entity. Invocation context should support cancellation, deadline and diagnostics. Plugins register concrete types per world. No persistent implementation object or constructor is necessary.

Concurrent asynchronous calls are desired; exact concurrency contract is open. Proposed default: bounded concurrent dispatch, no execution/completion ordering guarantee, cooperative cancellation, no automatic retries for side-effecting methods, application-controlled synchronization for hardware/shared resources. Never hold a world mutation lock while awaiting application execution. SDK must process incoming calls and outgoing responses concurrently to avoid nested-call deadlocks. Optional component revision checks would prevent lost read-modify-write updates. Individual mutations should be atomic; batch atomicity/transactions are not decided.

## 6. Queries, relationships and reactivity

Proposed query representation independent of language: all/any/none component predicates, concrete behaviour predicates, interface predicates, entity IDs, typed relationship traversal, component projections. No field predicates in V1. Example: find entities with Mesh whose outgoing TransformParent edge targets an entity with RobotModel. Query results can include selected component tuples to avoid per-entity requests.

Proposed minimal relationship rules (not user-finalized): directed edges unique by (source, type, target), no edge payload initially, unrestricted cardinality/cycles, no cross-world edges, remove incident edges on entity deletion. Application logic enforces hierarchy semantics. Start with one-hop and bounded traversal; later explore nested/transitive queries, edge payloads, constraints and traversal of ordinary entity-reference fields.

Reactive queries should deliver an initial snapshot and ordered changes without a race between snapshot and subscription (revision-based proposal). Distinguish added/removed membership from component value updates, behaviour availability and explicit application events. Define slow-consumer policy, bounded queues, resync after gaps, cancellation and reconnection. These guarantees need formalization.

## 7. Protocol, bulk data and serialization

Agreed transport: WebSocket plus HTTP. Proposed single logical WebSocket protocol handles requests/responses, world operations, registration, incoming method dispatch, events, streams, subscriptions and cancellation. HTTP is for bulk payloads, not a duplicate REST world API. Candidate endpoints: `/v1/ws`, `/v1/transfers/{id}` upload/download, `/v1/blobs/{id}`, `/health`.

Envelope needs message kind, correlation/request ID, world context, target and payload; session negotiation, versioning, errors, timeouts, authentication and bounds must be specified. Runtime routes invocations to current execution registration; implementation can make further SDK calls while handling one.

Three distinct data concepts:
- Inline payload: ordinary small encoded value carried in WebSocket.
- External transfer: temporary operation-scoped representation of any large encoded value, transferred over HTTP transparently by SDK. Same logical type for 1 KB or 1 GB. Needs expiry, integrity, authorization, cleanup and cancellation.
- Blob: explicit application-visible durable binary content with independent access, potentially immutable and content-addressed. Supports large assets, range/incremental reads and efficient cloning. Blob storage details are proposed.

Streams represent ongoing sequences, not simply big stored values. Define multiplexing, backpressure, errors, termination and cancellation. Events are small notifications; proposed live delivery without replay. Large ordinary values may still need substantial memory to decode; use explicit streams/blobs when incremental processing is necessary. A transport benchmark should include 1 KB and 1 GB workloads, concurrent control traffic, bounded buffers and slow consumers.

Encoding not finalized: CBOR or MessagePack are leading candidates. Separate protocol envelope encoding, schema-defined value encoding and opaque binary content. Define exact mappings for numeric widths, 64-bit integers (TS bigint), float handling, variants, options, results, references and lists. Cross-language golden vectors and conformance tests are mandatory.

## 8. Persistence, lifecycle and portability

User requires regular persistence, independent worlds, cloning/restoration/movement and persistence of entities/data/attachments across plugin failure. Proposed implementation: periodic consistent snapshots + mutation journal + immutable blob store; no requirement that applications be event-sourced. Decide what acknowledgments guarantee (memory, buffered disk, durable disk) and crash-loss window. Initially persist all data components; events, streams, active invocations and live connections are transient. Fine-grained persistence policies are undecided and may belong to world configuration, not type identity.

World packages should be self-describing: manifest, exact schema definitions and dependencies, entities/component values, behaviour/service/system declarations, relationships, referenced blobs, optional WASM artifacts. Restore without original plugins: state is inspectable, missing executable functionality is unavailable. Clones have independent mutable state; immutable blobs may be shared. Proposed lifecycle: persisted/unloaded → inactive/loaded → running ↔ paused; exact transition rules open. External processes cooperate with lifecycle changes; never assume arbitrary tasks or physical devices can be safely suspended. Restoring a world should not replay physical commands or automatically activate hardware.

## 9. Runtime architecture and technology candidates

Rust standalone modular monolith, no mandatory message broker/database server/orchestrator. Logical modules: session management, schema registry, world manager, state store, query engine, execution registry/router, lifecycle, subscriptions, persistence, blob/transfer store and later WASM host. Application-level services (e.g. AssetService) are distinct from these internal modules.

Candidate libraries (recommendations, not binding decisions): Tokio; Axum/Hyper/Tower for HTTP/WebSocket; bytes; Serde; ciborium or rmp-serde; SHA-256; UUID; tracing; thiserror; clap; Wasmtime later. Verify current versions and suitability during implementation.

Proposed world store: dynamic validated serialized component values, not generated Rust structs for every application type. Index entity→types, type→entities, interface→concrete types, relationships in both directions. Structural queries need not decode values. Coordinate mutations per world and assign revisions; keep reads/execution concurrent where possible. Slow transfers and subscribers must not hold state locks. Optimize to columnar/archetype storage or shared memory later if warranted.

WASM: compile extended IDL to standard WIT host imports and executable exports; use Rust Wasmtime Component Model hosting as candidate. WASM registers concrete types like native plugins and uses the same logical world API. No bypass of state consistency; controlled host calls for read/write/query/invoke/events/blobs. Batch host calls to reduce boundary crossings. Data locality does not imply zero-copy. Sandboxing, resource limits, reentrant calls, artifact trust and activation require design. Portable worlds could include WASM code; native implementations remain external dependencies.

Hard real-time: preserve future execution/communication profiles (reliable, latest-value, best-effort, lossless, bounded real-time), potentially a separate preallocated real-time domain synchronized with the normal world. Do not promise hard deadlines on ordinary general-purpose runtime paths.

## 10. Repository direction

```text
framework/
  Cargo.toml
  specs/                       # normative documents
  crates/
    schema/ idl-parser/ idl-compiler/ codegen/
    protocol/ encoding/ query/
    runtime-core/ runtime-server/ runtime-storage/ runtime-execution/
    sdk-rust/ cli/
    runtime-wasm/              # later
  apps/runtime/ apps/inspector/
  sdks/python/ sdks/typescript/
  conformance/schemas/ encoding/ queries/ protocol/
  examples/movement/ sensors/ assets/
```

Illustrative layout; avoid premature crate proliferation. Runtime and Rust SDK share protocol/schema/encoding crates. Python and TS SDKs implement the same spec with native idioms; Node and browser share TS core. The generic browser inspector uses only public SDK/reflection APIs and can browse/edit state, schemas, relationships, availability, subscribe to changes and invoke methods. Browser session must not register implementations; enforce on server, not just SDK.

## 11. Implementation roadmap

1. Schema compiler: WIT-inspired grammar, semantic model, canonical IR, Rust generation.
2. Local world engine: isolated worlds, entities, components, structural queries, relationships, mutation ordering.
3. Networked runtime: WebSocket sessions, schema installation, Rust SDK.
4. Executable functionality: stateless behaviours, inherited interfaces, services, external systems, registration/reconnect.
5. Reactivity and communication: subscriptions, events, streams, cancellation, flow control.
6. Persistence and bulk data: snapshots, recovery, cloning, blobs, HTTP transfers.
7. Language interoperability: Python and TS codegen/SDKs, shared conformance tests.
8. Browser inspector: dynamic reflection, editing, visualization and invocation.
9. Portable execution: WASM backend; runtime scheduling, shared memory and real-time optimizations later.

Validate early using independent plugins in different languages sharing only schemas: scene creator, movement system, renderer, and a sensor behaviour implementing an inherited interface. Test plugin disconnection/rebinding, persistence/recovery, cloning isolation, 1 GB typed method payload and blob transfer, and reactive discovery. No WASM or hard real-time prerequisite for the first prototype.

## 12. Outstanding decisions (do not treat as finalized)

| Question | Suggested starting point |
|---|---|
| Schema compatibility/evolution | Exact versions and explicit migration |
| Schema fingerprint/canonicalization | Canonical IR + dependency-aware hash |
| Binary encoding | Evaluate CBOR vs MessagePack |
| Relationship identity/payload/constraints | Unique directed tuple; no payload; application constraints |
| Reference deletion | Allow dangling references; error on resolution |
| Persistence policy | Persist all component values initially |
| Durability | Periodic snapshots; evaluate journal and acknowledgment levels |
| Concurrent invocation | Bounded async concurrency; app-controlled synchronization |
| Duplicate execution registrations | Reject second active registration per concrete type/world |
| Component revisions | Optional compare-and-set |
| Transactions | Defer general transactions; decide batch semantics |
| Stream delivery | Explicit flow control, bounded queues |
| Event delivery | Live only, no replay initially |
| World activation/pause | Cooperative external execution; formalize lifecycle |
| Runtime persistence format | Evaluate |
| System scheduling | Local plugin scheduling first |
| WASM ABI and capabilities | Generate WIT; controlled host API later |
| Hard real-time | Separate future execution domain; characterize deadlines |
| Security/session model | Cooperative authorized environment; enforce browser restrictions |

## 13. Next task for the receiving agent

The user wants to continue collaboratively, not receive multiple-choice questionnaires. Ask focused open-ended questions only when needed. Track explicit requirements, agreed decisions, proposals, trade-offs and unresolved questions separately. Challenge complexity; do not silently turn a suggested default into a settled decision. Do not reintroduce a provider abstraction or C# runtime. Use illustrative code as illustrative, not as finalized grammar/API.

Next deliverable: draft **Specification 001 — World Model v0.1**. Define terminology, normative identity and uniqueness rules, world isolation, composition and deletion semantics, schema/instance/availability distinctions, lifecycle, state vs execution, references, relationships, consistency invariants and conformance examples. Clearly mark unresolved choices. Review with user before freezing. Then proceed to the following independently maintained specifications:

1. World model
2. IDL (grammar, types, declarations, inheritance)
3. Schema IR (canonical representation, package resolution, fingerprints)
4. Queries (structural predicates, projections, relationships)
5. Value encoding
6. Protocol (sessions, operations, invocation and envelopes)
7. Communication (streams, events, subscriptions, bulk transfer)
8. Execution (registration, stateless functions, concurrency, lifecycle)
9. Persistence (snapshots, recovery, cloning, portability)
10. SDKs (semantics, codegen, reflection)
11. Runtime (Rust reference implementation)
12. WASM (portable execution and host interface)

Suggested instruction to paste alongside this file: “Read this architecture handoff as the context of an ongoing collaborative design. Preserve agreed decisions, distinguish proposals from requirements, and continue by drafting Specification 001 — World Model v0.1. Surface unresolved semantics with your recommended minimal defaults and rationale; ask open-ended questions rather than multiple choice. Do not start implementation yet unless requested.”
