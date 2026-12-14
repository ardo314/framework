# Periodic persistence and recovery

Mutation replies acknowledge authoritative **in-memory** state. They do not wait
for disk. A process crash can lose changes since the last completed checkpoint;
there is no per-mutation synced journal in this implementation. Start periodic
persistence explicitly and monitor its status. A failed or delayed checkpoint can
extend the loss window indefinitely, so the configured interval is not a durability
SLA. Under healthy operation the window includes the interval and checkpoint work.

## Embedding

`CheckpointStore` owns a private directory. `WorldStore::snapshot` captures a
consistent bounded snapshot without filesystem I/O. `CheckpointStore::save`
validates and publishes that snapshot. The transport's `Server::start_persistence`
runs these steps periodically, starting immediately. It returns a `PersistenceTask`
that must remain alive; dropping it stops scheduling. Only one persistence task is
admitted per server, including while a detached blocking write finishes.

The returned task exposes `status()` (a Tokio watch receiver with generation,
completion time and last observed error), `checkpoint_now().await` and
`stop().await`. Explicit checkpoints capture mutations completed before their
capture; concurrent later mutations can belong to the next checkpoint. Stop waits
for an admitted background write. Neither dropping the task nor shutting down the
server implicitly promises a final checkpoint. Hosts that require one should stop
new application writes, call `checkpoint_now`, check its result, then stop the task.
Standalone runtime configuration belongs to #25; no new CLI command is claimed.

Example startup/recovery, executed inside an existing Tokio runtime:

```no_run
use framework_runtime_core::{BlobLimits, BlobStore, CheckpointStore, SnapshotLimits, WorldStore};
use framework_runtime_core::network::{Capability, CredentialGrant, ParticipantKind, Server, ServerConfig};
use std::time::Duration;
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let checkpoints = CheckpointStore::open("runtime/checkpoints", SnapshotLimits::default())?;
let mut worlds = match checkpoints.recover()? {
    Some(worlds) => worlds,
    None => WorldStore::new()?,
};
if worlds.worlds().next().is_none() {
    worlds.create_world()?;
}
let mut blobs = BlobStore::open("runtime/blobs", BlobLimits::default())?;
// Protect every retained recovery generation before allowing collection.
blobs.set_checkpoint_roots(checkpoints.blob_keys())?;
// Only the trusted host may restore grants from recovered world state.
for id in worlds.worlds() {
    blobs.restore_world(worlds.world(id)?)?;
}
let first = worlds.worlds().next().ok_or("no world")?;
let grants = vec![CredentialGrant::new(
    "host-issued-example-credential-not-a-secret-0001",
    ParticipantKind::Native, [first], [Capability::Read, Capability::Write],
)?];
let server = Server::with_blobs(worlds, blobs, grants, ServerConfig::default())?;
let persistence = server.start_persistence(checkpoints, Duration::from_secs(5))?;
// Serve server.router() using the host's HTTP listener and monitor persistence.status().
persistence.checkpoint_now().await?;
persistence.stop().await;
# Ok(())
# }
# fn main() {}
```

Opening does blocking filesystem reads and schema compilation. Run startup/recovery
on a blocking worker when using it inside a running asynchronous service. The
periodic adapter already uses blocking workers. It captures state under world
access, then releases that access before all checkpoint file I/O. Snapshot capture
itself encodes values and can briefly delay world operations. Content I/O remains
serialized: an upload causes the checkpoint attempt to report busy and retry at
the next interval, rather than holding world access while waiting for the network.

## What survives

A whole store checkpoint includes each world's exact schema sources and canonical
fingerprints (including dependencies), entities and identity high-water marks,
schema-encoded component values, behaviour attachments, service/system singleton
declarations and directed relationship tuples. Schema source is reconstruction
input, excluded from its nominal fingerprint. Recovery recompiles the sources and
checks every recorded fingerprint before installing them. Component payloads use
the existing CBOR profile, so non-finite floats and reference meanings survive
without generic JSON serializer coercions.

Restored worlds are inactive. Registrations, execution connections, readiness,
invocations, streams, subscriptions, sessions and revision tokens are transient.
The store gets a fresh execution-local identity; numeric entity identities and
world order/high-water marks survive within it. Stored references are rebound to
their recovered containing world, including dangling references permitted by the
ordinary value semantics. Old runtime handles cannot address the recovered store.
Credentials are supplied again by the host using the recovered world identities.
[World packages](world-packages.md) build on this state representation for complete
exports, fresh-context cloning/import and host-controlled movement. No global world
identity or automatic cutover is introduced.

Blob bytes live separately. Every **retained checkpoint**, including the fallback
generation, pins its referenced content, even after live components stop referring
to it. Pins grant no world/client read authority. Publication, pruning and pin
updates exclude collection. The periodic adapter verifies live blob roots have
both content and world authorization before saving; a fabricated digest cannot
become authorized through periodic persistence. Host recovery must restore all
worlds/grants and checkpoint pins before collection or client access. Missing or
malformed content roots fail explicitly. The snapshot API by itself is a state
representation and does not resolve content; a host using it directly must perform
the corresponding blob validation and retention steps.

## Format, crash behavior and compatibility

Snapshot v1 is `FWSNAP01`, an eight-byte big-endian payload length, a 32-byte SHA-256
checksum and a strict JSON payload tagged `framework-world-snapshot-v1`. JSON carries
schema source/fingerprints and component CBOR byte arrays. It is an initial internal
format, not the portable world package from #19. Unknown fields/versions, malformed
schemas/values, fingerprint mismatches, duplicate persistent instances/components,
invalid entity high-water marks and invalid relationship endpoints are rejected.
No version migration is inferred.

Default limits are 64 MiB total serialized snapshot, 256 worlds, 100,000 entities
per world, 1,024 packages per world and the ordinary value codec's limits (including
16 MiB per component). Construction additionally bounds owned snapshot staging;
these limits are not a process-wide RSS guarantee. All limits apply to recovery
as well as capture. A checksum detects accidental corruption, not malicious
replacement; directories are trusted host-owned storage.

Each generation is written to a uniquely numbered `.tmp`, flushed with `sync_all`,
closed and renamed to a new `.bin` name. The previous checkpoint is never overwritten.
Unix also syncs the directory after publication and pruning. The newest two valid
generations are retained. The next open cleans recognized abandoned staging files,
validates generations and recovers the newest valid one. Truncated/corrupt state
can fall back to the prior valid generation; inspect `rejected_generations()` and
`generation()` to observe this additional loss. Unsupported versions, I/O errors
and configured-limit failures stop recovery rather than silently reverting them.
If no generation is valid, recovery fails. Unknown files are never deleted; opening
rejects symlinks and more than 1,024 recognized generation files.

The guarantee tested here is process-crash/interrupted-write recovery with file
sync and atomic visibility. Unix directory sync adds metadata durability. Windows
uses new immutable filenames and file sync without claiming a portable directory
flush. An unconditional power-loss guarantee across operating systems, filesystems,
controllers and hardware is not claimed. Normal mutation replies remain memory
acknowledgements on every platform.

Exclusive `.lock` files protect checkpoint and blob directories. A process crash
can leave them behind. The host must establish that no writer remains, then remove
the stale locks before reopening; automatic stale-lock guessing is intentionally
absent. After recovery, start a fresh listener and fresh sessions. Do not replay
physical calls or restore activation/readiness automatically.
