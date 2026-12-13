# Browser inspector

Build the public TypeScript SDK and inspector, then run the Rust static host from
the repository root:

```sh
npm ci --prefix sdks/typescript
npm run build --prefix sdks/typescript
npm ci --prefix apps/inspector
npm run build --prefix apps/inspector
cargo run -p framework-inspector
```

Open the printed URL (default `http://127.0.0.1:8080`). The host serves only the
inspector's built browser modules, HTML, stylesheet and public SDK modules. It does
not start an authoritative world runtime. `--listen IP:port` changes its binding;
`--assets DIRECTORY` selects an inspector directory containing `public` and `dist`;
`--sdk DIRECTORY` selects the built SDK `dist` directory. Missing assets fail startup.
Files are snapshotted at startup; rebuild and restart to apply changes.

Configure the runtime's `ServerConfig.allowed_origins` with the page's **exact
origin**, including scheme and port. Supply a Browser credential scoped to the
worlds you want to inspect. The inspector requests Read and Write, or just Read
when “Read only” is checked. “Allow schema installation” additionally requests
InstallSchema at connection time; “Allow lifecycle changes” requests Lifecycle.
The credential must grant each requested capability. Read only clears both options.
Connection options stay fixed until disconnect. The inspector never requests Execute, registers implementations,
or uses the Node SDK entry point. The credential field clears when connecting;
credentials are not written to browser storage or URLs. Use `wss://` for remote
connections, and serve the page over HTTPS when required by browser mixed-content
rules. The static host itself provides HTTP, without TLS termination.

Select a world to see its live entity IDs. Select an entity and component type to
read its value and opaque revision. Saving replaces the complete component using
that revision, including when attaching an absent component. If another client
changes it, the draft remains visible and the runtime rejects a stale write with
a revision conflict. Reload explicitly replaces the draft with current state.
Changing entity, component, world or connection discards the previous draft.

“Create entity” creates an empty entity in the selected world and selects it unless
you changed selection while waiting. The ID filter clears when the new entity is
selected. “Remove component” confirms the exact type/entity/world and uses the
last-read component revision. Canceling keeps the draft; a conflict preserves both
the draft and the peer's current value. Successful removal reloads the absent
component; the entity remains available for reattachment.

“Delete entity” confirms its world and ID. This deletes its current components,
behaviour attachments and incident relationships. It has no entity revision check
or undo operation. The runtime rejects deletion while an attached behaviour has a
registered implementation; rejection leaves data and editor drafts intact. Other
entities and their stored references remain unchanged, including references to the
now-missing entity. The live entity query clears selection on successful or peer
deletion. Read-only sessions disable all three mutation controls.

Create, remove and delete requests keep their captured world/entity even if you
change selection. Late replies cannot retarget mutations or repaint another world.
Already-sent mutations are never canceled or replayed after disconnect. If the
outcome is uncertain, reconnect and inspect the state before trying again.

The schema view renders verified reflection as text. “Refresh schemas” loads the
current snapshot without rebuilding the app; it preserves the selected component
draft and revision. Runtime shows lifecycle state, declared instances, availability
and cooperative reports through live observations. Framework errors include their
stable code. If a live feed loses continuity or the connection closes, the inspector
invalidates retained state and disables editing. Reconnect for a fresh snapshot;
pending writes are never replayed.

## Runtime declarations and lifecycle

Runtime lists behaviour attachments, service/system declarations, registration
availability and cooperative plugin reports. Availability describes registration;
it does not imply the world is Running or its owner is Ready. Report messages are
rendered as text and remain assertions made by plugins, not proof of device state.

With Write permission, select a kind and reflected concrete type to attach a
behaviour to an entity or declare a service/system singleton. IDs use positive
64-bit decimal text. Creation is idempotent and does not register code. Declaring a
system does not schedule or execute it. Removing a
row requires confirmation of its type, entity (if applicable) and world. A current
implementation registration can reject removal; input and instance data are retained.
Declarations remain editable in every lifecycle state. Reflection refresh restarts
the instance observation with the updated schema snapshot, so new executable types
can be declared without reconnecting or rebuilding. Component drafts are preserved.

Start/resume, Pause and Stop require the explicit Lifecycle connection option and
a credential granting that capability. Start is immediate; plugins acknowledge
independently, without a global readiness barrier. Pause blocks new admissions and
permits admitted work to drain. Stop confirms cooperative cancellation of existing
work and preserves world data, declarations and registrations. Pausing an inactive
world is disabled; the runtime still validates races with peer transitions. Controls
and reports follow live status; older reply generations cannot replace newer state.
Read-only sessions retain inspection and cannot declare, remove or change state.

Already-sent declarations, removals and lifecycle requests retain their captured
world and are never retargeted or replayed on reconnect. Late replies cannot repaint
a new world. Framework errors preserve input; inspect state before retrying an
unknown outcome. Loss of instance/lifecycle continuity invalidates the inspector.

## Relationships

The Relationships view selects an exact relationship type, anchor entity ID and
direction. Outgoing lists `anchor → neighbour`; incoming lists `neighbour → anchor`.
The entity fields suggest IDs from live entity discovery and accept positive 64-bit
decimal IDs without converting through JavaScript numbers. After another client
installs a relationship schema, use Refresh schemas to expose the new type.

Browse neighbours starts one public structural query subscription. It follows one
reverse step from potential neighbours to the fixed anchor, so additions, removals
and entity deletion update the direct neighbourhood live. This is a direct-neighbour
view, with no recursive traversal or complete graph snapshot. Changing the anchor,
type or direction replaces the subscription; stale handshakes are drained and
closed. Losing continuity invalidates the inspector and requires reconnection.

Add relationship uses the displayed direction and preserves the neighbour input.
Duplicate adds report “already present.” Each row offers removal with confirmation
of its exact source, type, target and world; entities/components remain unchanged.
Removing an already-absent tuple is idempotent. Relationships have no payload or
revision guard; self-links, cycles and multiple neighbours are allowed. The runtime
validates types, scope and endpoint existence. Failures retain input and show
framework error codes. Read-only sessions can browse but cannot add or remove.

In-flight mutations retain their original world and endpoints. Switching worlds or
disconnecting never retargets or replays them, and late replies cannot update the
new view. Inspect current state before retrying an uncertain outcome.

## Schema sources and installation

In Schemas, select an installed package to view its canonical source and fingerprint.
Reload sources fetches current source metadata without changing either editor draft.
Copy source uses the browser clipboard when available; if access is denied, the
text is selected for manual copy. Source is rendered as text and is never executed.

To install, connect with “Allow schema installation” and a Browser credential
granting InstallSchema. “Edit as new draft” copies the selected package source;
change its package version before changing an installed definition. Existing exact
versions are immutable. Reinstalling an identical package is idempotent. Add or remove
drafts to submit up to 16 package sources in one atomic request, including packages
that depend on each other. Include dependency package sources in that request,
even when those dependencies are already installed; identical installed packages
are accepted idempotently. Update self-import versions when copying a package to
a new version. The runtime compiles and validates the complete supplied set.
Invalid syntax, missing dependencies and version conflicts appear with framework
error codes and preserve every draft. Each draft is limited to 256 KiB characters;
the SDK additionally enforces UTF-8 byte and total-request limits.

After a successful install, the inspector refreshes verified reflection and canonical
sources. New component types become editable without rebuilding, and existing
component drafts and revision handles are preserved. Schema drafts remain visible
after installation. World or connection changes discard schema drafts and ignore
late replies from the previous view. Already-sent installs still apply to their
original world; switching worlds does not cancel them, retarget them or replay them.
An interrupted request can have an unknown outcome: inspect installed sources before
retrying. A failure to refresh after a successful install is reported separately.

## Lossless component JSON

The editor uses schema-directed notation and validates it through the public SDK:

| Schema value | JSON notation |
| --- | --- |
| `u64`, `s64`, entity reference | Quoted decimal integer, such as `"18446744073709551615"` |
| `list<u8>`, blob key | Lowercase even-length hex string; blob keys are 32 bytes |
| Record, component | Object with exactly the schema fields |
| Named alias or definition | Its underlying value, with no wrapper |
| Enum, flags | Case string, or array of distinct case strings |
| Variant | `{"case":"name","value":payload}`; null for an empty case |
| Option | `null` or `{"some":value}`; nested `Some(null)` is distinct |
| Result | `{"ok":value}` or `{"error":value}`; null for an empty arm |
| Behaviour reference | `{"entity":"1","typeId":"package/behaviour"}` |
| Service reference | `{"typeId":"package/service"}` |
| Nonfinite float, negative zero | `"NaN"`, `"Infinity"`, `"-Infinity"`, `"-0"` |
| Other scalars, lists, tuples | Ordinary JSON scalar or array |

References bind to the selected world and session. The editor bounds text to 2 MiB,
walk depth to 32 and traversed values to 32768; ordinary lists allow at most 4096
elements. SDK and runtime limits apply as well. Streams cannot be persisted in
components. This editor does not upload blob contents; it edits existing keys.

## Validation

```sh
npm test --prefix apps/inspector
```

Install Playwright Chromium first (`npx --prefix apps/inspector playwright install
chromium`), or set `FRAMEWORK_BROWSER_CHANNEL=msedge` to use installed Edge. The
suite starts a Rust static host and a separate real runtime with two worlds, then
checks browser edits, conflicting writes, live discovery, schema refresh, read-only
access, connection loss, lossless notation and desktop/mobile layout. No external
runtime or credential is needed. Screenshots are written to ignored
`apps/inspector/artifacts/`.

The remaining inspector scope is tracked in [issue #23](https://github.com/ardo314/framework/issues/23).
