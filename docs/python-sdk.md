# Asynchronous Python world client

The `framework-world-sdk` package requires Python 3.11 or newer. It uses
`asyncio` and `websockets` 15.x. Install the local distribution from the repository:

```sh
python -m pip install ./sdks/python
```

Connect to an embedding host's existing world using a host-issued credential:

```python
import asyncio
import os
from framework_sdk import Client


async def main():
    async with await Client.connect(
        "ws://127.0.0.1:7760/v1/ws", os.environ["FRAMEWORK_TOKEN"]
    ) as client:
        world = await client.world(client.worlds[0])
        # Requires this exact schema already installed by the host.
        counter = "test:sdk@1.0.0/counter"
        entity = await world.create_entity()
        before = await world.get_component(entity, counter)
        await world.set_component(entity, counter, {"value": 7}, expected=before.revision)
        current = await world.get_component(entity, counter)
        print(current.value)  # {"value": 7}
        await world.remove_component(entity, counter, expected=current.revision)
        await world.delete_entity(entity)


asyncio.run(main())
```

## Generated values and component adapters

Generate a Python module from the complete, explicitly supplied dependency set:

```sh
cargo run -p framework-schema -- generate-python crates/sdk/tests/fixtures/sdk.framework --output bindings.py
```

Output is deterministic and uses LF on every platform. Without `--output`, source
goes to stdout. Invalid schemas and missing exact dependencies fail before replacing
an existing output; the compiler rejects overwriting an input schema.

```python
from framework_sdk import Client, Capability
from bindings import SCHEMAS, test_sdk_v1_0_0 as schema


async def write_counter(url, token):
    async with await Client.connect(url, token, [Capability.WRITE]) as client:
        # Explicit compiled local contracts require no reflection permission.
        world = client.world_with_schemas(client.worlds[0], SCHEMAS)
        entity = await world.create_entity()
        await schema.counter.Value(value=7).set(world, entity)
        return entity.id


async def read_counter(world, entity):
    before = await schema.counter.Value.get(world, entity)
    if before.value is not None:
        await schema.counter.Value(value=before.value.value + 1).set(
            world, entity, expected=before.revision
        )
    return before
```

Each package has a namespace (`test_sdk_v1_0_0`), with declaration namespaces
(`counter`, `values`) and exact `TYPE_ID`/`PACKAGE_FINGERPRINT` metadata. Components
have a `Value` dataclass; named definitions have PascalCase dataclasses such as
`schema.values.Point(x=1.0, y=2.0)`. Classes are frozen and fields are keyword-only.
Fields use snake_case; Python keywords append `_`. Collisions with adapter methods
receive numeric suffixes (`get` becomes `get_2`). Natural names are reserved before
suffixes are assigned. Package namespace collisions and coexisting exact versions
are handled the same way. Types named `none`, `true` or `false` become `None_`,
`True_` or `False_`. Component `Value` is reserved; named definitions with that
spelling receive a suffix.

Aliases remain distinct dataclasses (`Count(value=7)`). Enums wrap case strings
(`Status(value="active")`), flags wrap frozen sets
(`Permissions(value=frozenset({"read"}))`), and variants have `case` and `value`
fields (`Payload(case="point", value=Point(x=1.0, y=2.0))`). A unit payload is
explicitly `None`. Generated annotations use concrete classes, `Literal` case names,
`Some[T]`, `Result[Ok, Err]`, tuples, lists and scoped reference types. The SDK
includes a `py.typed` marker.

`value.to_dynamic()` and `Type.from_dynamic(value)` convert generated shapes and
retain nominal wrappers; scalar/schema validation happens through the shared codec.
`value.encode(world.codec)` and `Type.decode(world.codec, data)` check the owning
package and its exact dependency fingerprints before using the dynamic codec.
Component `get`, `set` and `remove` do the same, preserving scoped revisions.
Local contracts cannot grant permissions or replace installed schemas; the runtime
still checks every operation and fingerprint.

Generate the complete linked graph in one module: nested generated values use that
module's exact Python classes. Dataclass constructors do not range-check values;
encoding and writes validate widths, fields, cases, nominal types and world scope.
Shape conversion also bounds depth (32), visited nodes (32,768) and container
elements (4,096). No new wire mapping is introduced.

Canonical metadata includes callable signatures and declaration identities, but this
generator emits ordinary values and component adapters only. Callable clients,
implementation dispatch and typed stream handles remain unfinished. Stream-valued
positions are annotated `Never` and the ordinary codec rejects them.

The default requested capabilities are Read and Write. The server intersects these
with the credential grant; `client.capabilities` and `client.worlds` expose the
negotiated permissions and world handles. A failed operation raises `RemoteError`
with a stable `code` and a bounded server `message`. Other SDK failures derive from
`FrameworkError`, including `ValueError`, `ProtocolError`, `BusyError` and
`ClosedError`. Timeouts use Python's `TimeoutError`; cancellation propagates
`asyncio.CancelledError`. Application code can distinguish a revision conflict from
transport failure without parsing human-readable text.

## Reflection and dynamic values

`await client.world(handle)` fetches canonical reflection through operation 2. It
checks package identities, domain-separated SHA-256 fingerprints and exact dependency
fingerprints. Reflection comes from the authenticated runtime's compiler-validated
schemas; Python does not compile IDL or claim to independently revalidate the entire
compiler's semantic rules. `world.schemas.packages` and
`world.schemas.declaration(type_id)` return detached metadata. If additional schemas
are installed externally, fetch a new world view for fresh reflection.

Components are exact field dictionaries, encoded in schema field order. Unknown or
missing fields fail. `world.codec` also encodes/decodes reflected value descriptors
with the ordinary schema-directed CBOR profile. Python values map as follows:

| Schema value | Python value |
| --- | --- |
| Integers | Range-checked `int`; `bool` is rejected as an integer |
| f32/f64 | `float`; declared wire width retained, f32 rounded on write, NaN normalized |
| bool, char, string | `bool` and Unicode `str`; char requires one Unicode scalar |
| Record/component | Dictionary with every exact field name |
| Named alias/record/enum/flags/variant | `Named(exact_type_id, value)` |
| Enum, flags | Case string, `frozenset` of case strings |
| Variant | `Variant(case, payload)`; unit payload is `None` |
| Tuple, list | `tuple`, `list`; direct `list<u8>` normalizes to `bytes` |
| Option | `None` or `Some(value)`; `Some(None)` preserves nested absence |
| Result | `Result(ok, value)`; unit payload is `None`, empty tuple payload is `()` |
| References | `Entity`, `Behaviour`, `Service`, `Blob` bound to one `Scope` |

Entity and reference addresses need not resolve to existing targets. References
from another world or connection fail even when their numeric IDs match. Blob keys
remain addresses; the codec does not authorize or fetch blob bytes. Ordinary values
reject stream types.

## Connection and resource behavior

One independent reader handles replies and lifecycle notifications. Requests are
correlated by ID, world and operation and may complete out of order. IDs increase
under a send lock. Malformed envelopes, unsupported server requests and notification
overflow close the connection and fail pending work. `client.failure` retains a
bounded diagnostic without raw messages or credentials. `next_notification()` yields
world-scoped lifecycle notifications; it raises after disconnection. This slice does
not create subscriptions or dispatch implementation calls.

`Config` defaults to 1 MiB frames, 32 pending requests, 32 queued notifications and a
10-second request timeout. Negotiation can lower frame and pending-request limits.
The codec additionally bounds depth (32), items (32,768), arrays (4,096) and UTF-8
strings (256 KiB). It builds a bounded intermediate CBOR tree before applying schema
checks. Large-value HTTP transfer is not negotiated. Proxy auto-discovery is disabled;
the supplied endpoint is connected directly. `wss://` uses the WebSocket library's
normal TLS verification.

A cancelled or locally timed-out sent request retains admission until its reply or
connection teardown. This bounds abandoned work; cancellation does not roll back a
mutation. Disconnect or a send timeout may leave a mutation's outcome unknown.
Create a new `Client` explicitly to reconnect. Requests are never replayed, and old
world/entity/revision handles cannot be reused on the new connection. Revision
handles also remain subject to the server's bounded eviction policy.

## Validation

```sh
python sdks/python/tests/run_conformance.py
```

The runner builds a loopback Rust test host and the Rust schema compiler, generates
fresh Python bindings, runs the installed Python package's tests, and checks a
Python-written `u64::MAX` with the Rust SDK. Tests cover all 58
shared vectors using actual reflected schemas, truncated/malformed CBOR, exact
nominal/world identities, component mutations, revision conflicts, capability
restrictions, concurrency, reconnect, reply correlation, cancellation, timeout,
notification overflow and disconnect, generated annotations/name collisions,
nominal conversions, typed component revisions and Write-only contracts with stale
fingerprint rejection. CI runs on Windows/Linux with Python 3.11 and
3.14. Query APIs, implementation registration/dispatch, events,
streams and HTTP transfers remain unfinished in [issue #21](https://github.com/ardo314/framework/issues/21).
