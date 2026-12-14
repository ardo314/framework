//! Client-owned values, addresses and immutable reflection. No authoritative state.
pub mod encoding;
mod identity;
mod query;
pub(crate) mod registry;
pub(crate) mod validate;
mod value;
mod value_error;
use crate::schema::{CanonicalDeclaration, DeclarationKind, SchemaPackage, SchemaPackages};
pub use encoding::{
    CallValue, CallValueCodec, EncodingError, EncodingLimits, StreamValue, ValueCodec,
};
pub use identity::*;
pub use query::*;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
pub use value::Value;
pub use value_error::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WorldState {
    Inactive = 0,
    Running = 1,
    Paused = 2,
}
#[derive(Debug, Clone, Copy)]
pub struct WorldLimits {
    pub max_value_depth: usize,
}
impl Default for WorldLimits {
    fn default() -> Self {
        Self {
            max_value_depth: 64,
        }
    }
}
#[derive(Debug, thiserror::Error)]
pub enum MetadataError {
    #[error("{0}")]
    Invalid(String),
    #[error("{scope} identity exhausted")]
    IdentifierExhausted { scope: &'static str },
    #[error("schema type unavailable: {0}")]
    TypeNotFound(String),
    #[error("wrong kind for {type_id}: expected {expected:?}, found {actual:?}")]
    WrongTypeKind {
        type_id: String,
        expected: DeclarationKind,
        actual: DeclarationKind,
    },
    #[error("not executable: {type_id} ({actual:?})")]
    NotExecutable {
        type_id: String,
        actual: DeclarationKind,
    },
    #[error("foreign reference scope: {actual}, expected {expected}")]
    WorldMismatch { expected: WorldId, actual: WorldId },
    #[error("conflicting exact schema {package}")]
    SchemaConflict {
        package: String,
        installed: String,
        incoming: String,
    },
}
/// Reference and schema context for a client world. It contains no entities or server state.
#[derive(Debug)]
pub struct SchemaContext {
    pub(crate) id: WorldId,
    pub(crate) schemas: registry::Registry,
}
pub(crate) type World = SchemaContext;
impl SchemaContext {
    pub fn new() -> Result<Self, MetadataError> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        #[allow(deprecated)] // fetch_update supports the declared Rust 1.85 minimum.
        let scope = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| MetadataError::IdentifierExhausted {
                scope: "client context",
            })?;
        Ok(Self {
            id: WorldId {
                store: scope,
                local: 1,
            },
            schemas: registry::Registry::default(),
        })
    }
    pub fn install_packages(&mut self, packages: &SchemaPackages) -> Result<(), MetadataError> {
        self.schemas.install(packages)
    }
    pub fn declaration(&self, id: &str) -> Option<&CanonicalDeclaration> {
        self.schemas.declaration(id)
    }
    pub fn declarations(&self) -> impl Iterator<Item = &CanonicalDeclaration> {
        self.schemas.declarations()
    }
    pub fn package(&self, id: &str) -> Option<&SchemaPackage> {
        self.schemas.package(id)
    }
    pub fn packages(&self) -> impl Iterator<Item = &SchemaPackage> {
        self.schemas.packages()
    }
    pub fn entity_address(&self, id: EntityId) -> EntityHandle {
        EntityHandle { world: self.id, id }
    }
    pub fn blob_reference(&self, key: impl Into<Arc<[u8]>>) -> BlobRef {
        BlobRef {
            world: self.id,
            key: key.into(),
        }
    }
    pub fn component_type(&self, id: &str) -> Result<ComponentType, MetadataError> {
        Ok(ComponentType {
            world: self.id,
            id: self.schemas.require_kind(id, DeclarationKind::Component)?,
        })
    }
    pub fn relationship_type(&self, id: &str) -> Result<RelationshipType, MetadataError> {
        Ok(RelationshipType {
            world: self.id,
            id: self
                .schemas
                .require_kind(id, DeclarationKind::Relationship)?,
        })
    }
    pub fn executable_type(&self, id: &str) -> Result<ExecutableType, MetadataError> {
        let declaration = self
            .declaration(id)
            .ok_or_else(|| MetadataError::TypeNotFound(id.into()))?;
        if !matches!(
            declaration.kind,
            DeclarationKind::Behaviour | DeclarationKind::Service | DeclarationKind::System
        ) {
            return Err(MetadataError::NotExecutable {
                type_id: id.into(),
                actual: declaration.kind,
            });
        }
        Ok(ExecutableType {
            world: self.id,
            id: id.into(),
            kind: declaration.kind,
        })
    }
    pub fn behaviour_address(
        &self,
        entity: EntityHandle,
        concrete: &str,
    ) -> Result<BehaviourRef, MetadataError> {
        self.local(entity.world())?;
        Ok(BehaviourRef {
            entity,
            concrete: self
                .schemas
                .require_kind(concrete, DeclarationKind::Behaviour)?,
        })
    }
    pub fn service_reference(&self, concrete: &str) -> Result<ServiceRef, MetadataError> {
        Ok(ServiceRef {
            world: self.id,
            concrete: self
                .schemas
                .require_kind(concrete, DeclarationKind::Service)?,
        })
    }
    pub(crate) fn local(&self, actual: WorldId) -> Result<(), MetadataError> {
        if self.id == actual {
            Ok(())
        } else {
            Err(MetadataError::WorldMismatch {
                expected: self.id,
                actual,
            })
        }
    }
    pub(crate) fn check_type(
        &self,
        component: &ComponentType,
    ) -> Result<&CanonicalDeclaration, MetadataError> {
        self.local(component.world())?;
        self.schemas
            .require_kind(component.id(), DeclarationKind::Component)?;
        self.declaration(component.id())
            .ok_or_else(|| MetadataError::TypeNotFound(component.id().into()))
    }
}
