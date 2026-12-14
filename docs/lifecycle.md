# World activation and cooperative plugin lifecycle

This document describes the runtime's internal implementation. Rust snippets refer
to private app/test code, not an importable library API. Applications use the
[SDKs](rust-sdk.md) and [standalone executable](runtime.md).

Each new world begins `Inactive`. Its schemas, entities, components, relationships
and executable declarations remain inspectable and editable in every lifecycle state.
Registration availability and execution permission are separate: `InstanceStatus`
and `resolve_behaviour`/`resolve_service` still expose registrations while inactive.
Resolution does not authorize or invoke execution.

`start()` takes effect immediately, even with no ready plugins. There is no global
readiness barrier. Each execution connection acknowledges the current start request
independently; ready plugins may work while other plugins are pending or failed.

| Operation | Previous state | Requested state | New work | Previously admitted work |
| --- | --- | --- | --- | --- |
| `start` | Inactive or Paused | Running | Each ready plugin independently | Previous stop cancellation remains in force |
| `pause` | Running | Paused | Blocked immediately | May finish cooperatively |
| `stop` | Running or Paused | Inactive | Blocked immediately | Cooperative cancellation requested |

Repeating an operation whose target is already current succeeds without changing the
request or reports. Pausing an inactive world returns `InvalidLifecycleTransition`.
Start/resume, pause and stop preserve data, declarations, connections and registrations.
They do not run callbacks or application functions. Stop does not unload the world.

## Requests, reports and readiness

`lifecycle_request()` returns an opaque world-bound `LifecycleRequest`. A changed
target gets a fresh checked request identity and resets each live connection's report
to `Pending`. Identities never wrap: exhaustion returns a typed error before changing
state, reports or cancellation signals. A failed transition leaves the previous state
in effect, including when a stop fails. Request identities have no wire/persistence
format and are not component revisions.

Hosts deliver requests to plugins outside world access, or plugins can inspect them
through a host adapter. `report_lifecycle(connection, request, status)` accepts reports
only for a live local connection and the exact current request. Delayed reports for a
previous pause/start are rejected. Reconnection receives a fresh identity and Pending
status, even if it registers the same concrete type. A report from its old connection
cannot make the replacement ready.

| Report | Meaning for the current request |
| --- | --- |
| Pending | No completion reported; new work cannot be admitted |
| Ready while Running | This connection is ready to accept new work |
| Ready while Paused | The plugin reports its admitted work has drained and its systems are quiescent |
| Ready while Inactive | The plugin reports cancellation/shutdown handling and quiescence |
| Failed(message) | The plugin reports failure applying the request; new work remains blocked |

Reports are cooperative assertions, not runtime proof of device state. Pending or
Failed plugins do not delay world transitions or ready peers. A plugin may explicitly
recover from Failed to Ready, or withdraw readiness by reporting Pending. Reports can
be inspected with `plugin_lifecycle_status` and `plugin_lifecycle_statuses`; one current
report is stored per live connection. Failure messages are bounded to 4096 UTF-8 bytes
before storage, and no status history or notification queue is retained. Disconnect
removes the report and its registrations; declarations and component data survive.

## Execution admission and in-flight work

`admit_behaviour`, `admit_service` and `admit_system` validate the address/declaration,
resolve its current concrete registration and check both Running state and that
owner's Ready report. They return an `ExecutionPermit` describing one admitted unit
of local work. Invalid addresses and unavailable registrations retain their ordinary
typed errors; otherwise disabled worlds return `WorldExecutionDisabled` and unready
owners return `PluginNotReady`. Registering a type never starts execution.

```rust
use crate::{ExecutionDirective, PluginLifecycleStatus, WorldState, WorldStore};
use framework_schema::{SchemaSource, compile_packages};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let schemas = compile_packages(&[SchemaSource {
    name: "worker.framework",
    text: "package demo:lifecycle@1.0.0; service worker;",
}])?;
let mut store = WorldStore::new()?;
let id = store.create_world()?;
let world = store.world_mut(id)?;
world.install_packages(&schemas)?;
let service = world.declare_service("demo:lifecycle@1.0.0/worker")?;
let executable = world.executable_type(service.concrete_type())?;
let connection = world.connect_execution()?;
world.register_implementation(connection, &executable)?;
assert_eq!(world.state(), WorldState::Inactive);
let start = world.start()?;
assert_eq!(world.state(), WorldState::Running); // No readiness barrier.
world.report_lifecycle(connection, start, PluginLifecycleStatus::Ready)?;
let permit = world.admit_service(&service)?;
// Release world access before running application work in a host adapter.
world.pause()?;
assert_eq!(world.execution_directive(&permit)?, ExecutionDirective::Continue);
world.stop()?;
assert_eq!(world.execution_directive(&permit)?, ExecutionDirective::CancelRequested);
# Ok(())
# }
```

Hosts must release world guards before calling or awaiting application code. The
admission boundary defines existing work: a permit acquired before pause may finish,
even if actual plugin execution begins after pause. It does not authorize additional
work units. Plugins scheduling their own systems must follow the same admission and
polling rules; the runtime does not schedule systems.

`execution_directive(permit)` reports Continue across pause/resume, CancelRequested
after a stop, or Disconnected after its original owner disconnects. Stop cancellation
remains attached to old work after restart. A replacement owner cannot revive old
permits. Ready/Failed changes alone do not cancel already admitted work. These are
cooperative signals: application code may ignore them, and a permit is not a task ID,
security credential, completion record or guarantee that a process has stopped.

Unregistering a concrete implementation does not cancel an already admitted unit owned
by a still-live connection. Per-call routing, dispatch fencing/replacement behavior,
deadlines, cancellation delivery, completion tracking and late-result handling belong
to #12. This local API performs no dispatch and retains no in-flight task registry.
The [WebSocket adapter](protocol.md) delivers lifecycle notifications and fenced
reports. No automatic timer converts silence to Ready or Failed: its heartbeat policy
can disconnect an unresponsive session, but cannot infer hardware suspension.

## Reconstruction and hardware

Lifecycle state, readiness reports and permits are transient execution data. The
existing construction path always creates an inactive world without registrations;
installing schemas or reconstructing declarations does not start it. Future restore,
clone and recovery adapters (#18/#19) must use that boundary and require explicit
start plus fresh plugin readiness. They must not restore Running state, replay physical
commands or infer readiness from saved component values.

The tests reconstruct state using current local methods to verify this default.
An export/restore loader, persistence and device drivers are not implemented here.
Even explicit activation only grants permission; application plugins decide how to
handle real devices. A requested Inactive or Paused state never claims that arbitrary
external work or hardware has actually stopped.
