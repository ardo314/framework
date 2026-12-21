//! Indexed metadata ranges; no application values are read or cloned.
use super::{InstanceStatus, PluginLifecycleStatus, World};
use crate::{EntityId, ExecutionConnection};
use std::ops::Bound::{Excluded, Included, Unbounded};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrowseKind {
    Entity,
    Behaviour,
    Service,
    System,
    Component,
    Report,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BrowseKey {
    pub id: u64,
    pub type_id: String,
}

pub(crate) struct BrowseRow<'a> {
    pub id: u64,
    pub type_id: &'a str,
    pub availability: Option<InstanceStatus>,
    pub report: Option<&'a PluginLifecycleStatus>,
}

impl World {
    pub(crate) fn browse_exists(&self, entity: Option<u64>) -> bool {
        entity.is_none_or(|id| self.entities.contains_key(&EntityId(id)))
    }

    pub(crate) fn browse_rows<'a>(
        &'a self,
        kind: BrowseKind,
        entity: Option<u64>,
        after: &'a BrowseKey,
    ) -> Box<dyn Iterator<Item = BrowseRow<'a>> + 'a> {
        let row = |id, type_id| BrowseRow {
            id,
            type_id,
            availability: None,
            report: None,
        };
        let instance = |id, type_id| BrowseRow {
            id,
            type_id,
            availability: Some(self.executables.availability(type_id)),
            report: None,
        };
        match kind {
            BrowseKind::Entity => Box::new(
                self.entities
                    .range((Excluded(EntityId(after.id)), Unbounded))
                    .map(move |(id, _)| row(id.to_u64(), "")),
            ),
            BrowseKind::Component => Box::new(
                self.entities
                    .get(&EntityId(entity.unwrap_or(0)))
                    .into_iter()
                    .flat_map(move |values| {
                        values.range::<str, _>((Excluded(after.type_id.as_str()), Unbounded))
                    })
                    .map(move |(type_id, _)| row(entity.unwrap_or(0), type_id.as_ref())),
            ),
            BrowseKind::Service | BrowseKind::System => {
                let types = if kind == BrowseKind::Service {
                    &self.executables.services
                } else {
                    &self.executables.systems
                };
                Box::new(
                    types
                        .range::<str, _>((Excluded(after.type_id.as_str()), Unbounded))
                        .map(move |type_id| instance(0, type_id.as_ref())),
                )
            }
            BrowseKind::Behaviour => {
                let lower = Included(EntityId(entity.unwrap_or(after.id)));
                let upper = entity.map_or(Unbounded, |id| Included(EntityId(id)));
                Box::new(self.executables.behaviours.range((lower, upper)).flat_map(
                    move |(id, types)| {
                        let start = if id.to_u64() == after.id {
                            Excluded(after.type_id.as_str())
                        } else {
                            Unbounded
                        };
                        types
                            .range::<str, _>((start, Unbounded))
                            .map(move |type_id| instance(id.to_u64(), type_id.as_ref()))
                    },
                ))
            }
            BrowseKind::Report => Box::new(
                self.lifecycle
                    .plugins
                    .range((
                        Excluded(ExecutionConnection {
                            world: self.id,
                            local: after.id,
                        }),
                        Unbounded,
                    ))
                    .map(|(connection, report)| BrowseRow {
                        id: connection.local,
                        type_id: "",
                        availability: None,
                        report: Some(report),
                    }),
            ),
        }
    }
}
