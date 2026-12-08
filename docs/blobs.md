# Durable binary content

`BlobStore` in `framework-runtime-core` stores immutable SHA-256-addressed content
in a host-owned directory. A schema `blob` remains a reference, distinct from
ordinary `list<u8>`, temporary HTTP value transfers and transient typed streams.
The reference's 32-byte key is the SHA-256 digest; the existing value codec encodes
it as a byte string and binds it to the decoding world. Historical opaque blob
keys still round-trip through the codec but cannot resolve in this storage backend.

Create the store with `BlobStore::open(path, BlobLimits::default())`. Feed
`begin_upload(world_id, length, sha256)` with bounded `write_chunk` calls and then
`finish`. Completion checks exact length and digest, syncs the file and publishes
it by rename. Dropping an upload removes staging. Reads use `length` and
`read_range` with a caller-provided bounded buffer. These APIs block; async hosts
must run them on blocking workers. A digest or a fabricated world-bound reference
alone never grants read access. Successful upload grants access in its world.

Content is retained by references anywhere in stored component values, including
nested lists, records, nominal wrappers, options, variants and results. The host
calls `collect(&world_store)` to mark all worlds and remove unreferenced objects.
Completed uploads have a 60-second default grace period to attach their reference
to world data. A reference held only by an application or in an invocation is not
a permanent root. Collection removes expired world grants even if another world
still retains the same content. After collection, re-uploading the actual bytes
is required to regain access; knowing the hash does not suffice.

The host-only `share(source_world, target_world, reference)` hook verifies source
access and grants the target a reference to the same immutable object, with the
same attachment grace period. No bytes are copied. Removing one world's references
cannot remove content retained by the other. This is the content-sharing primitive
for [full world cloning and package export](world-packages.md).
Clients cannot invoke this hook to broaden their session's world access.

The directory has one exclusive owner, enforced by a create-new `.lock` file.
Successful close releases that lock. After a process crash, the host must establish
that no owner is alive and remove the stale `.lock` before reopening. Opening
cleans interrupted staging files and verifies every recognized object's length,
resource limits and full digest in bounded memory. The directory is private runtime
storage and must not be modified by other software. File sync and atomic visibility
are provided. The [checkpoint reference](persistence.md) specifies process-crash
recovery and platform-specific directory durability; no stronger universal power-loss
guarantee is claimed.

Content files survive reopening. World grants are execution-local and are not an
independent persistence format. Before collection or client access after recovery,
the trusted host must restore **all** owning worlds and call `restore_world` on each.
This verifies every referenced key exists before adding grants. It must never be
called in response to an untrusted request or merely because a client stored a hash.
[Periodic checkpoints](persistence.md) protect content referenced by retained recovery
generations independently of live references. World packages add temporary export
leases; these retain directory ownership and bytes until the last plan is dropped.
Imports/clones use fresh inactive world contexts rather than persistent global identity.

Default limits: 16 GiB per object, 64 GiB total finalized bytes, 64 KiB per chunk,
65,536 objects and 65,536 world grants. Staging reserves its declared length in
addition to existing content, including for duplicate uploads. A store admits one
upload at a time; it never exposes partial objects. Disk quota includes finalized
content plus that single staging reservation, rather than a process memory cap.

## HTTP adapter

Construct `Server::with_blobs(worlds, blobs, credentials, config)` to expose
`/v1/blobs/{world}/{lowercase-sha256}` alongside the WebSocket endpoint. A server
constructed with `Server::new` has no content store and returns 501 for these
operations after authentication. `{world}` is the session's negotiated numeric
world handle. Use the `x-framework-session` header with the same hex session
credential used by temporary HTTP transfers; the session must negotiate the HTTP
profile (`framework-value-cbor-v1+http-v1`). Browser Origin restrictions apply to
every request, including CORS preflight.

- PUT requires Write, exact Content-Length and a body matching the URL digest.
  Success is 201. The URL digest supplies the resulting blob key, so a client can
  encode it in a schema value without a second response body. Upload is sequential
  and bounded, with no interrupted-upload resume. Disconnect or the configured
  `transfer_ttl` aborts staging; completed content belongs to the world rather than
  to the session. No lifecycle activation is required.
- GET requires Read and an existing grant to this world. A single explicit
  `Range: bytes=start-end` (inclusive) returns 206 and Content-Range. Iterate ranges
  of at most 64 KiB to read a large object. End is clamped at EOF. Open-ended ranges
  and GET without Range work when the remaining content fits 64 KiB. Empty objects
  support a normal GET; empty/invalid ranges return 416. Responses expose length,
  digest, Accept-Ranges and Content-Range through CORS. There is no multipart range
  or suffix-range support.
- Missing world capability is 403; unavailable content is 404; integrity failure
  is 422; resource limits are 413; conflicting content I/O is 429. Filesystem errors
  are 503 and do not expose host paths.

The adapter uses blocking workers, a two-chunk upload queue, and independent world
access. Content I/O is serialized initially: conflicting reads, uploads and explicit
`Server::collect_blobs` calls report busy instead of waiting behind a slow uploader.
World control traffic remains available. Collection runs on a blocking worker and
serializes its mark/sweep with world mutation; it does not wait for network data.
The HTTP maximum range is additionally constrained by the core's configured chunk
limit. Configure that limit to at least 64 KiB for the default HTTP chunk size.
