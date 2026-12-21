#![doc = include_str!("../../../../docs/lifecycle.md")]

use super::World;
#[cfg(test)]
use crate::SystemRef;
use crate::{BehaviourRef, Error, ExecutionConnection, ServiceRef, WorldId};
use std::collections::BTreeMap;

/// Requested execution state, independent of registration and plugin cooperation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WorldState {
    /// Loaded and editable; new execution is disabled. This is the initial state.
    #[default]
    Inactive,
    /// Ready plugins may execute independently; other plugins do not block start.
    Running,
    /// New work is disabled; previously admitted work may finish cooperatively.
    Paused,
}

/// Opaque world-bound request token used to fence delayed plugin reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LifecycleRequest {
    world: WorldId,
    sequence: u64,
    state: WorldState,
}

impl LifecycleRequest {
    /// Returns this world's checked execution-local generation for adapter fencing.
    /// It is not a globally unique or persistent request identity.
    pub fn generation(self) -> u64 {
        self.sequence
    }
    /// Returns the target requested by the world, not a physical-device status.
    #[cfg(test)]
    pub fn state(self) -> WorldState {
        self.state
    }
    /// Returns the world to which this request belongs.
    #[cfg(test)]
    pub fn world(self) -> WorldId {
        self.world
    }
}

/// Latest cooperative report for the current request, scoped to one live connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginLifecycleStatus {
    /// No response to the current request. Silence never implies completion.
    Pending,
    /// The plugin reports that it has applied the current request.
    /// For Running this admits new work; for Paused/Inactive it reports quiescence.
    Ready,
    /// The plugin reports failure; it cannot admit new work until it reports Ready.
    Failed(String),
}

/// A local admission observation for one unit of plugin work, not a task/route ID.
/// Hosts must admit work and then release world access before running application code.
#[derive(Debug)]
pub struct ExecutionPermit {
    connection: ExecutionConnection,
    last_stop: u64,
}

impl ExecutionPermit {
    /// Returns the registration owner that was ready when the work was admitted.
    pub fn connection(&self) -> ExecutionConnection {
        self.connection
    }
}

/// Cooperative instruction for previously admitted work, with no forced suspension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionDirective {
    /// Work admitted before a pause may finish.
    Continue,
    /// A stop occurred after admission, even if the world has since restarted.
    CancelRequested,
    /// The original execution connection has disconnected.
    Disconnected,
}

#[derive(Debug, Default)]
pub(super) struct Lifecycle {
    state: WorldState,
    sequence: u64,
    last_stop: u64,
    pub(super) plugins: BTreeMap<ExecutionConnection, PluginLifecycleStatus>,
}

impl Lifecycle {
    pub(super) fn connect(&mut self, connection: ExecutionConnection) {
        self.plugins
            .insert(connection, PluginLifecycleStatus::Pending);
    }
    pub(super) fn disconnect(&mut self, connection: ExecutionConnection) {
        self.plugins.remove(&connection);
    }
}

impl World {
    /// Returns the requested state. Running never waits for all plugins to be ready.
    pub fn state(&self) -> WorldState {
        self.lifecycle.state
    }

    /// Returns the current request for hosts/plugins to inspect and acknowledge.
    pub fn lifecycle_request(&self) -> LifecycleRequest {
        LifecycleRequest {
            world: self.id,
            sequence: self.lifecycle.sequence,
            state: self.state(),
        }
    }

    /// Starts or resumes immediately. Each plugin must acknowledge this request
    /// independently before admitting work; an unready peer cannot block ready peers.
    /// Repeating start while running preserves the request and all reports.
    ///
    /// # Errors
    /// Returns identifier exhaustion before changing lifecycle state or reports.
    pub fn start(&mut self) -> Result<LifecycleRequest, Error> {
        self.transition(WorldState::Running)
    }

    /// Immediately blocks new work while existing work may finish. Plugin Ready
    /// reports for this pause mean cooperative quiescence, not forced suspension.
    ///
    /// # Errors
    /// Rejects inactive worlds and exhausted request counters without changes.
    pub fn pause(&mut self) -> Result<LifecycleRequest, Error> {
        if self.state() == WorldState::Inactive {
            return Err(Error::InvalidLifecycleTransition {
                from: self.state(),
                to: WorldState::Paused,
            });
        }
        self.transition(WorldState::Paused)
    }

    /// Returns to inactive immediately, preserving data and registrations. Existing
    /// permits observe cooperative cancellation, including after a later restart.
    /// Repeated stop in inactive state preserves the current request and reports.
    ///
    /// # Errors
    /// Returns identifier exhaustion before changing state or cancellation signals.
    pub fn stop(&mut self) -> Result<LifecycleRequest, Error> {
        self.transition(WorldState::Inactive)
    }

    /// Lists current reports for live connections. Transitions reset them to Pending.
    pub fn plugin_lifecycle_statuses(
        &self,
    ) -> impl Iterator<Item = (ExecutionConnection, &PluginLifecycleStatus)> {
        self.lifecycle
            .plugins
            .iter()
            .map(|(connection, status)| (*connection, status))
    }

    /// Returns one live connection's report for the current request.
    ///
    /// # Errors
    /// Rejects foreign or disconnected connections.
    pub fn plugin_lifecycle_status(
        &self,
        connection: ExecutionConnection,
    ) -> Result<&PluginLifecycleStatus, Error> {
        self.check_connection(connection)?;
        self.lifecycle
            .plugins
            .get(&connection)
            .ok_or(Error::ExecutionConnectionNotFound(connection))
    }

    /// Applies a cooperative report for the exact current request. Reports can
    /// recover from Failed to Ready explicitly, without restarting other plugins.
    /// Failure details are limited to 4096 UTF-8 bytes, with no retained history.
    ///
    /// # Errors
    /// Rejects foreign/stale requests, invalid connections and oversized failures.
    pub fn report_lifecycle(
        &mut self,
        connection: ExecutionConnection,
        request: LifecycleRequest,
        status: PluginLifecycleStatus,
    ) -> Result<(), Error> {
        self.check_connection(connection)?;
        self.local(request.world)?;
        if request != self.lifecycle_request() {
            return Err(Error::StaleLifecycleRequest);
        }
        if matches!(&status, PluginLifecycleStatus::Failed(message) if message.len() > 4096) {
            return Err(Error::LifecycleFailureTooLong { limit: 4096 });
        }
        self.lifecycle.plugins.insert(connection, status);
        Ok(())
    }

    /// Admits one behaviour unit of work after resolving its concrete registration.
    ///
    /// # Errors
    /// Returns address/availability errors, disabled-world or plugin-not-ready errors.
    pub fn admit_behaviour(&self, address: &BehaviourRef) -> Result<ExecutionPermit, Error> {
        self.admit(self.resolve_behaviour(address)?)
    }

    /// Admits one service unit of work after resolving its concrete registration.
    ///
    /// # Errors
    /// Returns address/availability errors, disabled-world or plugin-not-ready errors.
    pub fn admit_service(&self, address: &ServiceRef) -> Result<ExecutionPermit, Error> {
        self.admit(self.resolve_service(address)?)
    }

    /// Admits one plugin-scheduled system unit of work. This does not schedule it.
    ///
    /// # Errors
    /// Returns address/availability errors, disabled-world or plugin-not-ready errors.
    #[cfg(test)]
    pub fn admit_system(&self, address: &SystemRef) -> Result<ExecutionPermit, Error> {
        let owner =
            self.resolve_registration(self.system_status(address)?, address.concrete_type())?;
        self.admit(owner)
    }

    /// Polls a previously admitted work unit without waiting or running plugin code.
    /// Pause permits completion; stop requests cancellation; disconnect stays visible
    /// even when the concrete type is registered by a replacement connection.
    ///
    /// # Errors
    /// Rejects permits from another world.
    pub fn execution_directive(
        &self,
        permit: &ExecutionPermit,
    ) -> Result<ExecutionDirective, Error> {
        self.local(permit.connection.world)?;
        if !self.lifecycle.plugins.contains_key(&permit.connection) {
            return Ok(ExecutionDirective::Disconnected);
        }
        if permit.last_stop != self.lifecycle.last_stop {
            return Ok(ExecutionDirective::CancelRequested);
        }
        Ok(ExecutionDirective::Continue)
    }

    fn admit(&self, connection: ExecutionConnection) -> Result<ExecutionPermit, Error> {
        if self.state() != WorldState::Running {
            return Err(Error::WorldExecutionDisabled(self.state()));
        }
        if self.plugin_lifecycle_status(connection)? != &PluginLifecycleStatus::Ready {
            return Err(Error::PluginNotReady(connection));
        }
        Ok(ExecutionPermit {
            connection,
            last_stop: self.lifecycle.last_stop,
        })
    }

    fn transition(&mut self, state: WorldState) -> Result<LifecycleRequest, Error> {
        if state != self.state() {
            let next =
                self.lifecycle
                    .sequence
                    .checked_add(1)
                    .ok_or(Error::IdentifierExhausted {
                        scope: "lifecycle request",
                    })?;
            self.lifecycle.sequence = next;
            self.lifecycle.state = state;
            if state == WorldState::Inactive {
                self.lifecycle.last_stop = next;
            }
            for status in self.lifecycle.plugins.values_mut() {
                *status = PluginLifecycleStatus::Pending;
            }
        }
        Ok(self.lifecycle_request())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorldStore;

    #[test]
    fn exhausted_requests_never_wrap_or_reset_state_reports_or_cancellation() {
        let mut store = WorldStore::new().unwrap();
        let id = store.create_world().unwrap();
        let world = store.world_mut(id).unwrap();
        let owner = world.connect_execution().unwrap();
        world.lifecycle.sequence = u64::MAX - 1;
        let request = world.start().unwrap();
        world
            .report_lifecycle(owner, request, PluginLifecycleStatus::Ready)
            .unwrap();
        let permit = world.admit(owner).unwrap();
        for result in [world.pause(), world.stop()] {
            assert!(matches!(
                result,
                Err(Error::IdentifierExhausted {
                    scope: "lifecycle request"
                })
            ));
        }
        assert_eq!(world.lifecycle_request(), request);
        assert_eq!(world.start().unwrap(), request);
        assert_eq!(
            world.plugin_lifecycle_status(owner).unwrap(),
            &PluginLifecycleStatus::Ready
        );
        assert_eq!(
            world.execution_directive(&permit).unwrap(),
            ExecutionDirective::Continue
        );

        let other_id = store.create_world().unwrap();
        let other = store.world_mut(other_id).unwrap();
        other.lifecycle.sequence = u64::MAX;
        let inactive = other.lifecycle_request();
        assert!(matches!(
            other.start(),
            Err(Error::IdentifierExhausted { .. })
        ));
        assert_eq!(other.lifecycle_request(), inactive);
        assert_eq!(other.stop().unwrap(), inactive);
    }
}
