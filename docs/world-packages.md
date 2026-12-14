# World packages, cloning and movement

This document describes the runtime's internal implementation. Rust snippets refer
to private app/test code, not an importable library API. Applications use the
[SDKs](rust-sdk.md) and [standalone executable](runtime.md).

A world package contains one world's exact schemas/dependencies, persistent state,
relationships and every referenced durable blob. It needs no original plugin or
source files at the destination. Import and clone always create a fresh inactive
world context. Entity IDs and their local reference meaning survive inside that
context; old runtime handles cannot address it. No persistent global world identity
or automatic cross-runtime cutover is introduced.

The package/clone helpers below are retained as private test support. The runtime
CLI and public protocol currently expose no package export/import, clone or source
retirement command.

## Capture, write, prepare and restore

`WorldStore::prepare_world_export(world, blobs, limits)` captures a consistent owned
plan. It normalizes the exported world's local slot to one, includes only that
world, validates content authority and leases all referenced bytes. It performs no
filesystem/network I/O and retains no world borrow. Release world access before
calling `WorldExport::write_to`. The writer streams blob bytes in fixed 64 KiB
buffers, rechecking lengths and SHA-256 integrity as it writes. File publication,
file sync and host-level durability remain the caller's responsibility. A failed
write can leave partial output, which must not be published as a complete package.

`PreparedWorld::read_from(input, blobs, limits)` validates metadata, the exact
artifact set, schema/state integrity and all content before returning unpublished
state. It performs blocking I/O without borrowing a destination world store. Blob
uploads use bounded chunks (at most 64 KiB and the configured upload chunk limit).
Completed temporary uploads are leased, with their temporary world grants removed.
No target world or client grant is published during preparation. Dropping failed
or unused preparation releases its leases; verified orphan bytes can then be
collected. Existing immutable objects and existing worlds remain intact.

`PreparedWorld::restore(worlds, blobs)` checks destination context and all content
proofs, then publishes one fresh inactive world. It performs no filesystem/network
I/O. Schema compilation/value decoding can take bounded CPU time under the caller's
world mutation access. A failure leaves destination worlds and their identity
allocation watermark unchanged. Content proofs must belong to the exact blob store
used during preparation. Source state, execution registrations and other worlds are
never overwritten. Pass `None` when no content store is configured and the world
has no blobs; nonempty blob roots require one.

```no_run
use crate::{PreparedWorld, WorldPackageLimits, WorldStore};
use std::fs::{File, OpenOptions};
# fn example() -> Result<(), Box<dyn std::error::Error>> {
let mut source = WorldStore::new()?;
let source_id = source.create_world()?;
source.world_mut(source_id)?.create_entity()?;
let limits = WorldPackageLimits::default();
let export = source.prepare_world_export(source_id, None, limits)?;
// Release world locks before this blocking I/O.
let mut output = OpenOptions::new().create_new(true).write(true).open("world.package.tmp")?;
export.write_to(&mut output)?;
output.sync_all()?;
drop(output);
// Read the completed staging artifact; publication to other consumers is a host step.
let mut input = File::open("world.package.tmp")?;
let prepared = PreparedWorld::read_from(&mut input, None, limits)?;
let mut destination = WorldStore::new()?;
let restored = prepared.restore(&mut destination, None)?;
assert_ne!(restored, source_id);
assert_eq!(destination.world(restored)?.state(), crate::WorldState::Inactive);
// Export/import leaves the source present. Retirement is a separate host decision.
# Ok(())
# }
# fn main() {}
```

The transport exposes host-only `Server::prepare_world_export` on a blocking worker.
It releases world access before returning the owned plan. Run `write_to` and
`read_from` on blocking workers inside the application.
No new WebSocket client operation, session grant, native registration permission or
public SDK convenience is implied. Restore into host-owned stores before starting
the destination server and issue credentials for its fresh world identities.

## Cloning and retention

`WorldStore::clone_world(source, blobs, limits)` uses the same capture/restoration
path without serializing an archive or copying blob bytes. Alternatively,
`WorldExport::into_clone` converts an existing capture to prepared state. Mutable
components, attachments, singleton declarations and relationships are independent;
immutable content is shared by SHA-256 identity. No transient registrations,
connections, readiness, calls, streams, subscriptions or revision tokens survive.
Stored entity, behaviour, service and blob references bind to the new world.
Identity high-water marks preserve deleted entity IDs within the captured history.

Export and prepared-content leases protect bytes independently of live components
and retained checkpoints. Removing source references or retiring its world cannot
invalidate an admitted capture. A lease does not grant another world read access;
knowing or storing its digest still cannot authorize export/clone. Directory ownership
is retained while any plan uses that content, even if its BlobStore owner is dropped.
Drop plans after writing/restoring when their retention is no longer needed. There
is no implicit expiry or persistence for an application-held plan.

## Explicit host movement

For a precise handoff, the host must stop new source work and coordinate cooperative
quiescence before capturing. A capture from a running world is also allowed for
cloning, but subsequent source edits are outside that capture. The host then writes
and verifies a complete package, restores it at the destination, inspects it and
establishes any required destination checkpoint before retiring the source. There
is no distributed transaction, automatic source deletion, call replay or automatic
destination activation. New plugins, credentials, readiness and an explicit start
are required for execution at the destination.

`WorldStore::retire_world(world, blobs)` explicitly removes an inactive world with
no execution connections and revokes its content grants. Pass the configured blob
store even when no current component references content, so staging grants are
removed too. Other worlds' data, content leases and checkpoint roots remain intact;
world allocation IDs are not reused. Active or connected core worlds reject removal.

`Server::retire_world(world)` rejects active worlds first, then disconnects sessions
granted that world and removes its store/world-handle entry. This retires their
normal transient work and registrations. A session spanning other worlds loses its
connections there too; those worlds' persistent state survives. Locally created
execution connections not owned by sessions can still block retirement. Cooperative
physical quiescence remains the host's responsibility, not proof supplied by an
inactive lifecycle flag. Retirement is an in-memory mutation: checkpoint the source
again if its removal must survive a process crash. A retained fallback may still
contain the old source, which recovers inactive and must never be auto-activated.

## Format, validation and bounds

Package v1 consists of `FWWORLD1`, an eight-byte big-endian manifest length, a
32-byte SHA-256 manifest checksum, the strict JSON manifest, one checked single-world
snapshot, and the blob bodies in manifest order. The manifest's format is
`framework-world-package-v1`; it carries state length/hash and sorted unique
32-byte content hashes with exact lengths. The embedded snapshot includes exact IDL
source, canonical package/dependency fingerprints and schema-directed CBOR component
values. It uses snapshot v1 from [persistence.md](persistence.md), normalized to one
world slot; the manifest binds its exact bytes. There are no archive paths to extract.

The decoder rejects unknown versions/fields, duplicate or unsorted content, missing
or extra artifact declarations, trailing bytes, truncation, length/digest mismatches,
unavailable content, bad schemas, dependency/fingerprint mismatches, invalid values
and invalid world topology. It never fetches missing schemas or plugins. SHA-256
checks accidental corruption and content identity; this format is not a signature
or provenance/authentication system. Import is an explicit trusted host operation,
with content authority established by actually supplying verified bytes.

Default bounds: a 1 MiB manifest, 4,096 blobs, 16 GiB per blob and 64 GiB total blob
bytes, plus the 64 MiB snapshot and its existing schema/value limits. Serialized
state is held in bounded application memory; large blob bodies are streamed. These
are not process-wide RSS limits. Destination BlobStore disk/object/grant limits also
apply, including duplicate-upload staging reservations. A failed import may leave
verified unreferenced objects until collection; it does not promise a filesystem
transaction over all blob files. Use `clone_world` for same-store sharing without
that byte-transfer cost. Unknown future versions are rejected without inferred
migration. Standalone commands/configuration and generated SDK conveniences remain
separate work.
