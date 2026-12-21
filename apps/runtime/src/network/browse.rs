//! Bounded, stateless keyset reads shared by finite reads and page observations.
use super::{
    ServerConfig,
    protocol::{self, Protocol, ProtocolError, list, option_type, primitive, text, tuple, types},
};
use crate::{
    InstanceStatus, PluginLifecycleStatus, Value, World,
    world::browse::{BrowseKey, BrowseKind},
};
use framework_schema::ValueType;

const MAX_PAGE: u16 = 128;
const SCAN_LIMIT: usize = 4096;

fn key_type() -> ValueType {
    types(vec![primitive("u64"), text()])
}
fn request_type() -> ValueType {
    types(vec![
        primitive("u8"),
        option_type(primitive("u64")),
        text(),
        option_type(key_type()),
        primitive("u16"),
    ])
}
pub(super) fn page_type() -> ValueType {
    types(vec![
        primitive("bool"),
        list(types(vec![
            primitive("u64"),
            text(),
            primitive("u8"),
            text(),
        ])),
        option_type(key_type()),
    ])
}

pub(super) struct Browse {
    kind: BrowseKind,
    entity: Option<u64>,
    search: String,
    after: BrowseKey,
    limit: usize,
}

impl Browse {
    pub fn decode(protocol: &Protocol, body: &[u8]) -> Result<Self, ProtocolError> {
        let bad = ProtocolError::malformed;
        let mut fields =
            protocol::into_tuple(protocol.decode_body(&request_type(), body)?)?.into_iter();
        let kind = match protocol::u8_value(fields.next())? {
            0 => BrowseKind::Entity,
            1 => BrowseKind::Behaviour,
            2 => BrowseKind::Service,
            3 => BrowseKind::System,
            4 => BrowseKind::Component,
            5 => BrowseKind::Report,
            _ => return Err(bad()),
        };
        let Some(Value::Option(entity)) = fields.next() else {
            return Err(bad());
        };
        let entity = entity.map(|v| protocol::u64_value(Some(*v))).transpose()?;
        if entity == Some(0)
            || (kind == BrowseKind::Component && entity.is_none())
            || (entity.is_some() && !matches!(kind, BrowseKind::Component | BrowseKind::Behaviour))
        {
            return Err(bad());
        }
        let search = protocol::text_value(fields.next())?.to_ascii_lowercase();
        if search.len() > 256 {
            return Err(bad());
        }
        let Some(Value::Option(after)) = fields.next() else {
            return Err(bad());
        };
        let after = if let Some(value) = after {
            let mut key = protocol::into_tuple(*value)?.into_iter();
            let id = protocol::u64_value(key.next())?;
            let type_id = protocol::text_value(key.next())?;
            let valid = match kind {
                BrowseKind::Entity | BrowseKind::Report => id > 0 && type_id.is_empty(),
                BrowseKind::Service | BrowseKind::System => id == 0 && !type_id.is_empty(),
                BrowseKind::Behaviour | BrowseKind::Component => {
                    id > 0 && !type_id.is_empty() && entity.is_none_or(|e| e == id)
                }
            };
            if !valid {
                return Err(bad());
            }
            BrowseKey { id, type_id }
        } else {
            BrowseKey::default()
        };
        let limit = protocol::u16_value(fields.next())?;
        if limit == 0 || limit > MAX_PAGE {
            return Err(bad());
        }
        Ok(Self {
            kind,
            entity,
            search,
            after,
            limit: usize::from(limit),
        })
    }

    pub fn page(&self, config: &ServerConfig, world: &World) -> Result<Value, ProtocolError> {
        let exists = world.browse_exists(self.entity);
        let mut rows = Vec::new();
        let mut last = None;
        let mut more = false;
        let mut bytes = 0usize;
        if exists {
            let mut candidates = world
                .browse_rows(self.kind, self.entity, &self.after)
                .peekable();
            let limit = self.limit.min(config.max_query_results);
            for _ in 0..SCAN_LIMIT {
                if rows.len() == limit {
                    break;
                }
                let Some(row) = candidates.next() else {
                    break;
                };
                let (status, message) = match (row.availability, row.report) {
                    (Some(InstanceStatus::Available), _) => (2, ""),
                    (Some(InstanceStatus::Unavailable), _) => (1, ""),
                    (_, Some(PluginLifecycleStatus::Ready)) => (1, ""),
                    (_, Some(PluginLifecycleStatus::Failed(message))) => (2, message.as_str()),
                    _ => (0, ""),
                };
                let matched = self.search.is_empty()
                    || match self.kind {
                        BrowseKind::Entity => row.id.to_string().contains(&self.search),
                        BrowseKind::Report => message.to_ascii_lowercase().contains(&self.search),
                        _ => row.type_id.to_ascii_lowercase().contains(&self.search),
                    };
                if matched {
                    let cost = 64usize
                        .saturating_add(row.type_id.len().saturating_mul(2))
                        .saturating_add(message.len());
                    if bytes.saturating_add(cost) > config.max_message_bytes / 2 {
                        if rows.is_empty() {
                            return Err(ProtocolError::new(
                                "result_limit",
                                "browse row exceeds metadata limit",
                            ));
                        }
                        more = true;
                        break;
                    }
                    bytes += cost;
                    rows.push(tuple(vec![
                        Value::U64(row.id),
                        Value::String(row.type_id.into()),
                        Value::U8(status),
                        Value::String(message.into()),
                    ]));
                }
                last = Some((row.id, row.type_id));
            }
            more |= candidates.peek().is_some();
        }
        let next = if more {
            last.map(|(id, type_id)| tuple(vec![Value::U64(id), Value::String(type_id.into())]))
        } else {
            None
        };
        Ok(tuple(vec![
            Value::Bool(exists),
            Value::List(rows),
            protocol::optional(next),
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorldStore;

    #[test]
    fn sparse_page_continues_after_bounded_unmatched_scan() {
        let mut store = WorldStore::new().unwrap();
        let id = store.create_world().unwrap();
        let world = store.world_mut(id).unwrap();
        for _ in 0..SCAN_LIMIT + 10 {
            world.create_entity().unwrap();
        }
        let mut browse = Browse {
            kind: BrowseKind::Entity,
            entity: None,
            search: "not-an-id".into(),
            after: BrowseKey::default(),
            limit: 100,
        };
        let mut first = protocol::into_tuple(browse.page(&ServerConfig::default(), world).unwrap())
            .unwrap()
            .into_iter();
        assert_eq!(first.next(), Some(Value::Bool(true)));
        assert_eq!(first.next(), Some(Value::List(vec![])));
        assert_eq!(
            first.next(),
            Some(protocol::optional(Some(tuple(vec![
                Value::U64(SCAN_LIMIT as u64),
                Value::String(String::new())
            ]))))
        );
        browse.after.id = SCAN_LIMIT as u64;
        let second =
            protocol::into_tuple(browse.page(&ServerConfig::default(), world).unwrap()).unwrap();
        assert_eq!(
            second,
            vec![
                Value::Bool(true),
                Value::List(vec![]),
                protocol::optional(None)
            ]
        );
    }
}
