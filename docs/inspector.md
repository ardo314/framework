# Browser inspector

Core NATS sessions use the runtime's HTTP session endpoint. See
[Core NATS setup and transport contract](nats.md) for deployment and SDK connection
configuration.

Build the public TypeScript SDK and inspector, then run its Node backend from
the repository root:

```sh
npm ci --prefix sdks/typescript
npm run build --prefix sdks/typescript
npm ci --prefix apps/inspector
npm run build --prefix apps/inspector
npm start --prefix apps/inspector
```

Open the printed URL (default `http://127.0.0.1:8080`). The host serves only the
inspector's built browser modules, HTML, stylesheet and public SDK modules. It does
not start an authoritative world runtime. `--listen IP:port` changes its binding;
`--assets DIRECTORY` selects an inspector directory containing `public` and `dist`;
`--sdk DIRECTORY` selects the built SDK `dist` directory. Missing assets fail startup.
Files are snapshotted at startup; rebuild and restart to apply changes. Pass host
options after `--`, for example `npm start --prefix apps/inspector -- --listen 127.0.0.1:8082`.

Start the separate [standalone runtime](runtime.md), then enter its printed HTTP session
endpoint and the generated browser credential from `runtime.local.json`. The default
runtime configuration allows this inspector's `http://127.0.0.1:8080` origin.

Configure the runtime's `ServerConfig.allowed_origins` with the page's **exact
origin**, including scheme and port. Supply a Browser credential scoped to the
worlds you want to inspect. The inspector requests Read and Write, or just Read
when “Read only” is checked. “Allow schema installation” additionally requests
InstallSchema at connection time; “Allow lifecycle changes” requests Lifecycle.
“Allow invocation” requests Invoke. The credential must grant each requested
capability. Read only clears all three options.
Connection options stay fixed until disconnect. The inspector never requests Execute, registers implementations,
or uses the Node SDK entry point. The credential field clears when connecting;
credentials are not written to browser storage or URLs. Use `wss://` for remote
connections, and serve the page over HTTPS when required by browser mixed-content
rules. The static host itself provides HTTP, without TLS termination.

## Editor workspace

Connecting hides the connection form and opens the editor. Disconnect or loss of
live observation continuity returns to the connection screen. The Instance menu
selects the world, shows lifecycle state, refreshes schemas and disconnects.
The Window menu toggles Worlds, Entities, Systems, Services, Definitions, Entity Inspector,
Schema Inspector and the existing schema, runtime, relationship, invocation and event
workflows. Drag a window tab onto another tab group to combine them, or onto an edge
of a group to dock beside it. Drag the divider to resize adjacent groups. The square
button maximizes or restores a group; the close button closes its active window.
Dividers can also be resized with arrow keys. Reset layout in the Window menu restores the default.
The browser stores only window IDs, active tabs and splitter sizes in local storage.

Worlds, Entities, Systems, Services and Definitions have independent search fields
and pages of up to 100 matching rows. Entity, system and service pages use runtime
metadata browsing and live page observations; Worlds and Definitions page their
session and reflection data locally. Systems and services show live declaration
availability. First, previous and next controls navigate current keyset pages.
An empty filtered page may have a continuation. A new search starts at the beginning;
there is no fixed total across concurrent changes. Entity ID suggestions use the
current entity page and accept manually entered IDs outside it.

Select an entity to see live pages of its attached components and behaviours.
Component attachment metadata contains exact type identities only. It never projects
component values or issues presence queries for every installed type. Browsing other
entity pages preserves the selection; deletion clears it. Schema refresh and the
explicit Refresh button renew attachment page observations. To edit a
component, expand its attachment row. The selected component's fields are editable
using controls for strings, integers, booleans, enum cases and lossless JSON for complex
values. Field edits update the same JSON draft used by Save component; invalid field
input blocks saving until corrected. The JSON editor supports all existing value notation.
Only one component section is expanded at a time; collapse preserves its draft, and
selecting another component loads its revision and value. Add Component opens a searchable picker;
initialize the selected type by entering field values or lossless JSON and saving with
the absent component revision. Types already visible on the current attachment page
are omitted from the picker. Selecting an existing component on another page loads
its actual value and revision. Add Behaviour attaches the selected type idempotently.
Attachment row action menus offer Inspect Schema and Remove. Behaviour and service
instance menus also open Invoke and Events with the instance's exact target selected
(including the entity for behaviours). Invocation requires the Invoke capability;
the existing explicit call and subscribe buttons start the operations. In Schema Inspector,
named value and typed reference IDs link directly to their reflected definitions.
Removal preserves the runtime's revision checks and implementation registration constraints.
The Runtime window has separate bounded live pages for behaviours, services,
systems and cooperative reports. Its raw metadata display contains only the current pages.

Definitions lists installed component, behaviour, service and system definitions.
Inspect Schema opens the schema inspector from a definition or instance row. It
shows exact identity, fingerprint, members and inherited interface contracts; select
View package source to open the corresponding canonical source in Schema Packages.
Drag a component or behaviour definition onto an entity row or the selected entity
inspector to initialize or attach it. Drop service and system definitions into their
corresponding windows to declare them. A definition can also be dropped onto the
Schema Inspector. Write permission is required for mutations.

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

## Reflected invocation

Invoke discovers concrete service and behaviour targets and their inherited methods
from public schema reflection. Systems and interfaces are not concrete call targets.
The signature shows the declaring interface/type, positional parameter order, result
shape and concrete fingerprint. Refresh schemas after new packages are installed;
no generated bindings or rebuild are needed. Same-target argument drafts survive
reflection refresh because installed exact versions are immutable.

Connect with “Allow invocation” and a Browser credential granting Invoke. Read-only
sessions can browse reflection but cannot call, including apparent getters; method
names do not imply absence of effects. Browser Execute is never requested. A native
owner must register the concrete implementation and independently report Ready in a
Running world. Framework errors such as unavailable owners or disabled worlds are
shown separately from application return values.

Enter arguments as a positional JSON array using the lossless value notation below.
For example, a single `u64` parameter uses `["18446744073709551615"]`. Named values
use their underlying shape. References bind to the selected world/session. Service
calls omit the entity; behaviour calls require a positive 64-bit entity ID. Arguments
are checked with the public SDK before a request is sent. The editor uses a 2 MiB
text/formatting budget, depth 32, bounded metadata/value traversal and at most 4096
items per ordinary list; SDK ordinary-codec byte limits also apply. Packed bytes and
expanded field/case names count toward display bounds. If a valid returned value
exceeds display bounds, the UI reports that the call completed but display failed.

Results render as text in the same notation. A top-level `result` (including named
aliases) is labeled as an application `ok` or `error` arm; an error arm is a completed
call, not a framework exception. Nested result fields retain their explicit JSON
arms without declaring an overall outcome. Void methods display `[]`. Framework
failures include their stable code, while input, client, transport and display
failures have separate labels. Inputs remain available after failures.

Deadlines are configurable from 1 to 60000 ms (default 30000); transport waits add
2000 ms. Cancel asks the SDK to cancel cooperatively and stops the local wait. It
cannot undo effects that have occurred. Changing target/method resets arguments and
results and cancels an outstanding call; changing a behaviour entity preserves its
argument draft while canceling old work. World/connection changes discard drafts.
Late replies cannot replace another target or world's result. Requests are never
replayed after reconnect; inspect state before retrying an uncertain outcome.

### Stream-bearing methods

Stream-bearing methods, including streams nested behind aliases/containers, use the
public SDK's transient call-value boundary. Represent a new input handle as
`{"stream":"1"}` inside its reflected value shape. The ID is a positive quoted
64-bit decimal, unique for that producer throughout one invocation, including retired
handles. Output IDs use an independent producer namespace. Numeric IDs have no
authority outside their original call/world/session and cannot restore old endpoints.
The ordinary component/event value notation continues to reject streams.

Invoke admits a stream scope, then shows input controls as handles open. Send item
accepts one schema-directed JSON value; Close input sends EOF; Fail input sends an
explicit reason of at most 256 UTF-8 bytes. Input errors preserve the draft. A send
may wait for receiver credit; its controls stay disabled while pending. Cancel call
remains available to end a blocked operation. Each output has a Read next button:
one click consumes one item or EOF, preserving bounded SDK receiver credit. The UI
does not automatically drain outputs. Payloads retain the lossless notation above;
stream producer failures are shown separately from item parsing errors and framework
invocation errors. Nested handles in arguments, results and stream items create
additional input/output controls. A parent EOF does not finish its child streams.

The method result can arrive while streams remain live. Its application ok/error arm
is independent of the scope terminal reason. Cancel and the original deadline remain
active until scope termination; pause permits admitted streams to continue, while
stop/cancel/deadline/disconnect end them. Context changes fence/cancel old work and
clear controls/results; nothing is replayed or resumed after reconnect.

At most 16 total handles are shown per invocation, matching the public SDK bound.
Output display retains at most 100 items and 256 KiB UTF-8 payload text, reporting
removal of older entries separately from delivery. Existing value traversal/text
bounds apply. If a received item or method result cannot be displayed, the UI reports
the display failure and cancels the invocation so hidden handles cannot remain live.
These are replaceable browser display limits; transport delivery/lifetime policy is
unchanged. Acceptance and review status are tracked in #23.

## Live application events

Events discovers concrete service/behaviour targets and their inherited events from
reflection, showing the declaring contract, concrete fingerprint and payload signature.
Refresh exposes installed schemas without generated bindings or a rebuild. A service
has no entity selector; a behaviour requires its positive 64-bit entity ID. Read-only
sessions can subscribe, including to persistent instances with no available owner.
No Invoke or Execute permission is requested for events, and the browser cannot publish.

Subscribe explicitly to one selected event. The log shows the world, concrete address,
contract/event and per-subscription sequence, with payloads in the lossless value
notation below. Result error arms inside an event are application data; they are not
framework failures. Event payloads and messages render as text. Stop closes the feed
and leaves its displayed entries; changing target/event/entity/world/connection closes
or drains the old feed and clears its log. Reconnect does not restore subscriptions.
Same-target schema refresh preserves the active feed. Clear displayed events does not
stop the feed or reset its sequence.

Live metadata page observations use a verified reflection snapshot. Refresh after schema
installation before creating instances of new types. If another client introduces
unreflected instance types first and continuity is lost, reconnect for fresh reflection
and explicitly subscribe again; the inspector does not silently recover or replay feeds.

Events are live-only, with no history, replay or durable acknowledgement. An
`event_gap` ends the feed and reports that missed events cannot be recovered; explicit
resubscription starts a fresh feed. Framework subscription failures include their
stable code. Runtime lifecycle/state observations remain separate from this log.

The browser retains at most 100 entries and 256 KiB of UTF-8 payload text.
It reports eviction of older displayed entries separately
from delivery gaps. These are replaceable display limits, not event delivery policy.
The existing value formatter also bounds traversal and expansion. An individual event
that exceeds formatting/display bounds is reported as received but undisplayable and
ends this subscription, retaining the previous visible entries. Stop, gaps, display
failure and disconnected periods may lose events; no automatic retry hides the loss.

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
metadata page observations with the updated schema snapshot, so new executable types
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
Live discovery may supply an initial ID only while an entity field is untouched.
Focusing or editing a relationship, runtime or invocation entity field makes its
draft user-owned until the world/connection changes. Discovery keeps suggestions
current without refilling a focused or user-cleared field, including after blur.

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
suite builds and starts the actual `framework-runtime` executable from `apps/runtime`
with isolated temporary configuration/storage and two worlds, alongside the inspector's
Node backend. Test state is seeded through the public SDK; no Rust fixture host or
runtime internals are imported. It then
checks browser edits, conflicting writes, live discovery, schema refresh, read-only
access, connection loss, lossless notation, reflected finite/streamed calls, typed
events and desktop/mobile layout. No external
runtime or credential is needed. Screenshots are written to ignored
`apps/inspector/artifacts/`.

Acceptance and continuation are tracked in [issue #23](https://github.com/ardo314/framework/issues/23).
