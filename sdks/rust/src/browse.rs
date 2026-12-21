//! Metadata-only keyset paging through the public runtime contract.
use crate::schema::DeclarationKind;
use crate::values::elements;
use crate::wire::protocol::{self, list, op, option_type, primitive, text, tuple, types};
use crate::{
    EntityHandle, Error, Notification, RemoteWorld, Result, SubscriptionId, Value, ValueType,
    WorldId,
};

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseKind {
    Entity,
    Behaviour,
    Service,
    System,
    Component,
    Report,
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BrowseKey {
    pub id: u64,
    pub type_id: String,
}
#[derive(Debug, Clone)]
pub struct BrowseRequest {
    pub kind: BrowseKind,
    pub entity: Option<EntityHandle>,
    pub search: String,
    pub after: Option<BrowseKey>,
    pub limit: u16,
}
impl BrowseRequest {
    pub fn new(kind: BrowseKind) -> Self {
        Self {
            kind,
            entity: None,
            search: String::new(),
            after: None,
            limit: 100,
        }
    }
    fn valid_key(&self, key: &BrowseKey) -> bool {
        match self.kind {
            BrowseKind::Entity | BrowseKind::Report => key.id > 0 && key.type_id.is_empty(),
            BrowseKind::Service | BrowseKind::System => key.id == 0 && !key.type_id.is_empty(),
            BrowseKind::Behaviour | BrowseKind::Component => {
                key.id > 0
                    && !key.type_id.is_empty()
                    && self.entity.is_none_or(|e| e.id().to_u64() == key.id)
            }
        }
    }
    fn body(&self, world: &RemoteWorld) -> Result<Value> {
        if self.entity.is_some_and(|e| e.world() != world.context_id()) {
            return Err(Error::Context);
        }
        if (self.kind == BrowseKind::Component && self.entity.is_none())
            || (self.entity.is_some()
                && !matches!(self.kind, BrowseKind::Component | BrowseKind::Behaviour))
            || self.search.len() > 256
            || !(1..=128).contains(&self.limit)
            || self.after.as_ref().is_some_and(|key| !self.valid_key(key))
        {
            return Err(Error::Value);
        }
        Ok(tuple(vec![
            Value::U8(self.kind as u8),
            protocol::optional(self.entity.map(|e| Value::U64(e.id().to_u64()))),
            Value::String(self.search.clone()),
            protocol::optional(
                self.after
                    .as_ref()
                    .map(|key| tuple(vec![Value::U64(key.id), Value::String(key.type_id.clone())])),
            ),
            Value::U16(self.limit),
        ]))
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowseRow {
    pub key: BrowseKey,
    pub status: u8,
    pub message: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowsePage {
    pub world: WorldId,
    pub exists: bool,
    pub rows: Vec<BrowseRow>,
    pub next: Option<BrowseKey>,
}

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
fn page_type() -> ValueType {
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
fn key(fields: &mut impl Iterator<Item = Value>, request: &BrowseRequest) -> Result<BrowseKey> {
    let id = protocol::u64_value(fields.next()).map_err(|_| Error::Protocol)?;
    let type_id = protocol::text_value(fields.next()).map_err(|_| Error::Protocol)?;
    let key = BrowseKey { id, type_id };
    if !request.valid_key(&key) {
        return Err(Error::Protocol);
    }
    Ok(key)
}
fn page(world: &RemoteWorld, request: &BrowseRequest, value: Value) -> Result<BrowsePage> {
    let mut fields = elements(value)?.into_iter();
    let Some(Value::Bool(exists)) = fields.next() else {
        return Err(Error::Protocol);
    };
    let Some(Value::List(raw)) = fields.next() else {
        return Err(Error::Protocol);
    };
    let Some(Value::Option(next)) = fields.next() else {
        return Err(Error::Protocol);
    };
    let next = next
        .map(|v| key(&mut elements(*v)?.into_iter(), request))
        .transpose()?;
    if raw.len() > usize::from(request.limit)
        || (!exists && (request.entity.is_none() || !raw.is_empty() || next.is_some()))
    {
        return Err(Error::Protocol);
    }
    let search = request.search.to_ascii_lowercase();
    let mut rows = Vec::new();
    let mut previous = request.after.as_ref();
    for row in raw {
        let mut fields = elements(row)?.into_iter();
        let identity = key(&mut fields, request)?;
        let status = protocol::u8_value(fields.next()).map_err(|_| Error::Protocol)?;
        let message = protocol::text_value(fields.next()).map_err(|_| Error::Protocol)?;
        if previous.is_some_and(|p| identity <= *p) {
            return Err(Error::Protocol);
        }
        let declaration = match request.kind {
            BrowseKind::Behaviour => Some(DeclarationKind::Behaviour),
            BrowseKind::Service => Some(DeclarationKind::Service),
            BrowseKind::System => Some(DeclarationKind::System),
            BrowseKind::Component => Some(DeclarationKind::Component),
            _ => None,
        };
        if let Some(kind) = declaration {
            world.with_metadata(|metadata| {
                if metadata
                    .declaration(&identity.type_id)
                    .is_none_or(|d| d.kind != kind)
                {
                    return Err(Error::Protocol);
                }
                Ok(())
            })?;
        }
        let valid = match request.kind {
            BrowseKind::Report => {
                status <= 2
                    && message.len() <= 4096
                    && (status == 2 || message.is_empty())
                    && message.to_ascii_lowercase().contains(&search)
            }
            BrowseKind::Entity => {
                status == 0 && message.is_empty() && identity.id.to_string().contains(&search)
            }
            BrowseKind::Component => {
                status == 0
                    && message.is_empty()
                    && identity.type_id.to_ascii_lowercase().contains(&search)
            }
            _ => {
                (1..=2).contains(&status)
                    && message.is_empty()
                    && identity.type_id.to_ascii_lowercase().contains(&search)
            }
        };
        if !valid {
            return Err(Error::Protocol);
        }
        rows.push(BrowseRow {
            key: identity,
            status,
            message,
        });
        previous = rows.last().map(|row| &row.key);
    }
    if next.as_ref().is_some_and(|n| {
        request.after.as_ref().is_some_and(|a| n <= a) || previous.is_some_and(|p| n < p)
    }) {
        return Err(Error::Protocol);
    }
    Ok(BrowsePage {
        world: world.context_id(),
        exists,
        rows,
        next,
    })
}

pub struct BrowseSubscription {
    world: RemoteWorld,
    request: BrowseRequest,
    id: SubscriptionId,
    sequence: u64,
    snapshot: Option<BrowsePage>,
}
// If an admitted subscription request is abandoned before its acknowledgement,
// the server may own a feed whose handle the caller cannot cancel.
struct SubscriptionFence(Option<std::sync::Arc<crate::client::Inner>>);
impl Drop for SubscriptionFence {
    fn drop(&mut self) {
        if let Some(inner) = &self.0 {
            inner.close_now();
        }
    }
}
impl RemoteWorld {
    pub async fn browse(&self, request: &BrowseRequest) -> Result<BrowsePage> {
        let reply = self
            .control(op::BROWSE, &request_type(), &request.body(self)?)
            .await?;
        page(self, request, self.decode(&reply, &page_type())?)
    }
    pub async fn subscribe_browse(&self, request: &BrowseRequest) -> Result<BrowseSubscription> {
        let body = request.body(self)?;
        let mut fence = SubscriptionFence(Some(self.inner()?));
        let reply = match self
            .control(op::SUBSCRIBE_BROWSE, &request_type(), &body)
            .await
        {
            Ok(reply) => reply,
            Err(error @ Error::Remote { .. }) => {
                fence.0 = None;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let mut fields =
            elements(self.decode(&reply, &protocol::subscription_snapshot_type(page_type()))?)?
                .into_iter();
        let id = protocol::u64_value(fields.next()).map_err(|_| Error::Protocol)?;
        if id != reply.id || protocol::u64_value(fields.next()).map_err(|_| Error::Protocol)? != 0 {
            return Err(Error::Protocol);
        }
        let snapshot = page(self, request, fields.next().ok_or(Error::Protocol)?)?;
        fence.0 = None;
        Ok(BrowseSubscription {
            world: self.clone(),
            request: request.clone(),
            id: SubscriptionId {
                world: self.context_id(),
                id,
            },
            sequence: 0,
            snapshot: Some(snapshot),
        })
    }
}
impl BrowseSubscription {
    pub fn id(&self) -> &SubscriptionId {
        &self.id
    }
    pub fn current(&self) -> Option<&BrowsePage> {
        self.world.inner().ok()?;
        self.snapshot.as_ref()
    }
    pub async fn unsubscribe(self) -> Result<()> {
        let mut fence = SubscriptionFence(Some(self.world.inner()?));
        self.world.unsubscribe(&self.id).await?;
        fence.0 = None;
        Ok(())
    }
    /// Apply a diagnostic notification from the client's bounded event receiver.
    pub fn decode(&mut self, notification: &Notification) -> Result<Option<&BrowsePage>> {
        if self.snapshot.is_none() {
            return Err(Error::SubscriptionEnded("closed".into()));
        }
        if notification.frame.world != Some(self.world.handle()) {
            return Ok(None);
        }
        let shape = match notification.frame.operation {
            op::BROWSE_CHANGED => protocol::subscription_snapshot_type(page_type()),
            op::SUBSCRIPTION_ENDED => protocol::subscription_ended_type(),
            _ => return Ok(None),
        };
        let mut fields =
            elements(self.world.decode_notification(notification, &shape)?)?.into_iter();
        if protocol::u64_value(fields.next()).map_err(|_| Error::Protocol)? != self.id.id {
            return Ok(None);
        }
        let sequence = protocol::u64_value(fields.next()).map_err(|_| Error::Protocol)?;
        if notification.frame.operation == op::SUBSCRIPTION_ENDED
            || self.sequence.checked_add(1) != Some(sequence)
        {
            self.snapshot = None;
            return Err(Error::SubscriptionEnded("resync_required".into()));
        }
        self.snapshot = None;
        self.snapshot = Some(page(
            &self.world,
            &self.request,
            fields.next().ok_or(Error::Protocol)?,
        )?);
        self.sequence = sequence;
        Ok(self.snapshot.as_ref())
    }
}
