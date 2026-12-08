use framework_schema::DeclarationKind;
use std::{fmt, sync::Arc};

/// Opaque execution-local world identity, scoped to a particular store instance.
/// It deliberately specifies no portable or wire representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorldId {
    pub(crate) store: u64,
    pub(crate) local: u64,
}

impl fmt::Display for WorldId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "world:{}:{}", self.store, self.local)
    }
}

/// Opaque entity identity meaningful only within its containing world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId(pub(crate) u64);

impl EntityId {
    /// Constructs a nonzero world-local ID without asserting existence or world scope.
    /// Bind it explicitly with `World::entity` before accessing state.
    pub fn from_u64(value: u64) -> Option<Self> {
        (value != 0).then_some(Self(value))
    }
    /// Returns the local integer used by the schema-value profile, not a global ID.
    pub fn to_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A world-bound entity address. Passing it to another world is rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityHandle {
    pub(crate) world: WorldId,
    pub(crate) id: EntityId,
}

impl EntityHandle {
    /// Returns the containing world's execution-local identity.
    pub fn world(&self) -> WorldId {
        self.world
    }
    /// Returns the world-local entity identity.
    pub fn id(&self) -> EntityId {
        self.id
    }
}

/// A validated, world-bound concrete component type from installed schemas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentType {
    pub(crate) world: WorldId,
    pub(crate) id: Arc<str>,
}

impl ComponentType {
    /// Returns the world in which the type was resolved.
    pub fn world(&self) -> WorldId {
        self.world
    }
    /// Returns the exact nominal type ID, including its package version.
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// A validated, world-bound relationship type from an installed schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationshipType {
    pub(crate) world: WorldId,
    pub(crate) id: Arc<str>,
}

impl RelationshipType {
    /// Returns the world in which the type was resolved.
    pub fn world(&self) -> WorldId {
        self.world
    }
    /// Returns the exact nominal relationship type ID, including package version.
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// A particular concrete behaviour address, independent of attachment/availability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BehaviourRef {
    pub(crate) entity: EntityHandle,
    pub(crate) concrete: Arc<str>,
}

impl BehaviourRef {
    /// Returns the world-bound containing entity.
    pub fn entity(&self) -> EntityHandle {
        self.entity
    }
    /// Returns the exact concrete behaviour type; this is never a selector.
    pub fn concrete_type(&self) -> &str {
        &self.concrete
    }
}

/// A particular concrete service address, independent of instance/availability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRef {
    pub(crate) world: WorldId,
    pub(crate) concrete: Arc<str>,
}

impl ServiceRef {
    /// Returns the containing world.
    pub fn world(&self) -> WorldId {
        self.world
    }
    /// Returns the exact concrete service type.
    pub fn concrete_type(&self) -> &str {
        &self.concrete
    }
}

/// A concrete world-singleton system address, independent of declaration/availability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemRef {
    pub(crate) world: WorldId,
    pub(crate) concrete: Arc<str>,
}

impl SystemRef {
    /// Returns the containing world.
    pub fn world(&self) -> WorldId {
        self.world
    }
    /// Returns the exact concrete system type.
    pub fn concrete_type(&self) -> &str {
        &self.concrete
    }
}

/// An installed concrete behaviour, service or system type in one world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutableType {
    pub(crate) world: WorldId,
    pub(crate) id: Arc<str>,
    pub(crate) kind: DeclarationKind,
}

impl ExecutableType {
    /// Returns the world in which the type was resolved.
    pub fn world(&self) -> WorldId {
        self.world
    }
    /// Returns the exact nominal type identity, including package version.
    pub fn id(&self) -> &str {
        &self.id
    }
    /// Returns Behaviour, Service or System; interfaces cannot register execution.
    pub fn kind(&self) -> DeclarationKind {
        self.kind
    }
}

/// An execution-local registration owner bound to one world connection.
/// Reconnection allocates a fresh identity; this is not a network session or credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExecutionConnection {
    pub(crate) world: WorldId,
    pub(crate) local: u64,
}

impl ExecutionConnection {
    /// Returns the world in which this connection can register implementations.
    pub fn world(&self) -> WorldId {
        self.world
    }
}

/// A world-bound blob reference. The filesystem store uses 32-byte SHA-256 keys;
/// constructing or decoding a reference does not grant content access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRef {
    pub(crate) world: WorldId,
    pub(crate) key: Arc<[u8]>,
}

impl BlobRef {
    /// Returns the containing world.
    pub fn world(&self) -> WorldId {
        self.world
    }
    /// Returns the opaque backend key without interpreting or resolving it.
    pub fn key(&self) -> &[u8] {
        &self.key
    }
}
