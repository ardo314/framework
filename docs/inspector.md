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
when “Read only” is checked. It never requests Execute, registers implementations,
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

The schema view renders verified reflection as text. “Refresh schemas” loads the
current snapshot without rebuilding the app; it preserves the selected component
draft and revision. Runtime shows lifecycle state, declared instances, availability
and cooperative reports through live observations. Framework errors include their
stable code. If a live feed loses continuity or the connection closes, the inspector
invalidates retained state and disables editing. Reconnect for a fresh snapshot;
pending writes are never replayed.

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
