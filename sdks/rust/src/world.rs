use crate::data::{
    EncodingLimits, EntityFilter, EntityHandle, EntityId, Presence, Query, QueryDirection,
    QueryRow, SchemaContext, World, WorldId,
};
use crate::schema::{DeclarationKind, SchemaPackage};
use crate::wire::{
    Invocation, MethodSchema, RequestHandle, StreamScope,
    protocol::{self, Envelope, Kind, bytes, list, op, option_type, primitive, text, tuple, types},
};
use crate::{Component, Error, Result, SdkValue, Value, ValueType, binding, client::Inner};
use std::{
    collections::BTreeSet,
    marker::PhantomData,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

pub(crate) struct WorldData {
    pub lifecycle: Mutex<Option<LifecycleStatus>>,
    pub inner: Weak<Inner>,
    pub metadata: Mutex<SchemaContext>,
    pub id: WorldId,
    pub handle: u64,
    pub encoding: EncodingLimits,
}
#[derive(Clone)]
pub struct RemoteWorld(pub(crate) Arc<WorldData>);
#[derive(Debug, Clone)]
pub struct Revision {
    world: WorldId,
    entity: EntityId,
    component: String,
    token: Vec<u8>,
}
pub struct ComponentRead<T> {
    pub value: Option<T>,
    pub revision: Revision,
}
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum LifecycleAction {
    Inspect = 0,
    Start = 1,
    Pause = 2,
    Stop = 3,
}
#[derive(Debug, Clone, Copy)]
pub struct LifecycleStatus {
    pub state: crate::data::WorldState,
    pub generation: u64,
}
pub struct CallOutput<T> {
    pub value: T,
    pub streams: Option<StreamScope>,
}
impl<T> CallOutput<T> {
    pub fn map<U>(self, convert: impl FnOnce(T) -> Result<U>) -> Result<CallOutput<U>> {
        Ok(CallOutput {
            value: convert(self.value)?,
            streams: self.streams,
        })
    }
}
#[derive(Clone)]
pub struct Callable {
    world: RemoteWorld,
    entity: Option<EntityHandle>,
    concrete: String,
}
pub struct DynamicCall {
    world: RemoteWorld,
    id: u64,
    request: Option<RequestHandle>,
    early_reply: Option<Envelope>,
    result: ValueType,
    streaming: bool,
    scope: Option<StreamScope>,
}
pub struct TypedCall<T> {
    call: DynamicCall,
    marker: PhantomData<fn() -> T>,
}
impl<T: SdkValue> TypedCall<T> {
    pub fn new(call: DynamicCall) -> Self {
        Self {
            call,
            marker: PhantomData,
        }
    }
    pub async fn streams(&mut self) -> Result<Option<StreamScope>> {
        self.call.streams().await
    }
    pub async fn cancel(&self) -> Result<()> {
        self.call.cancel().await
    }
    pub async fn wait(self) -> Result<CallOutput<T>> {
        T::validate_schema(&self.call.world)?;
        self.call.wait().await?.map(T::from_value)
    }
}
impl DynamicCall {
    pub fn id(&self) -> u64 {
        self.id
    }
    pub async fn streams(&mut self) -> Result<Option<StreamScope>> {
        if self.streaming && self.scope.is_none() {
            if let Some(reply) = &self.early_reply {
                check(&self.world.inner()?.peer, reply)?;
                return Err(Error::Protocol);
            }
            match self
                .request
                .as_mut()
                .ok_or(Error::Protocol)?
                .streams()
                .await
            {
                Ok(scope) => self.scope = Some(scope),
                Err(error) => {
                    let reply = self.request.take().ok_or(Error::Protocol)?.wait().await?;
                    self.early_reply = Some(reply);
                    check(
                        &self.world.inner()?.peer,
                        self.early_reply.as_ref().ok_or(Error::Protocol)?,
                    )?;
                    return Err(Error::Peer(error));
                }
            }
        }
        Ok(self.scope.clone())
    }
    pub async fn cancel(&self) -> Result<()> {
        let inner = self.world.inner()?;
        let reply = inner.peer.cancel(self.world.handle(), self.id).await?;
        check(&inner.peer, &reply)
    }
    pub async fn wait(mut self) -> Result<CallOutput<Value>> {
        let scope = self.streams().await;
        let reply = match self.early_reply.take() {
            Some(reply) => reply,
            None => self.request.take().ok_or(Error::Protocol)?.wait().await?,
        };
        let inner = self.world.inner()?;
        check(&inner.peer, &reply)?;
        let mut result =
            crate::values::elements(self.world.decode(&reply, &types(vec![bytes()]))?)?.into_iter();
        let bytes = protocol::bytes_value(result.next()).map_err(|_| Error::Protocol)?;
        let value = self.world.with_metadata(|world| {
            Ok(world
                .call_value_codec(self.world.0.encoding)?
                .decode(&self.result, &bytes)?
                .value)
        })?;
        Ok(CallOutput {
            value,
            streams: scope?,
        })
    }
}
impl RemoteWorld {
    pub fn cached_lifecycle(&self) -> Result<Option<LifecycleStatus>> {
        self.inner()?;
        Ok(*self.0.lifecycle.lock().map_err(|_| Error::Closed)?)
    }
    pub(crate) fn lifecycle_reply(&self, reply: &Envelope) -> Result<LifecycleStatus> {
        let mut fields = crate::values::elements(
            self.decode(reply, &types(vec![primitive("u8"), primitive("u64")]))?,
        )?
        .into_iter();
        let state = match protocol::u8_value(fields.next()).map_err(|_| Error::Protocol)? {
            0 => crate::data::WorldState::Inactive,
            1 => crate::data::WorldState::Running,
            2 => crate::data::WorldState::Paused,
            _ => return Err(Error::Protocol),
        };
        let status = LifecycleStatus {
            state,
            generation: protocol::u64_value(fields.next()).map_err(|_| Error::Protocol)?,
        };
        let mut cached = self.0.lifecycle.lock().map_err(|_| Error::Closed)?;
        if cached.is_none_or(|current| status.generation >= current.generation) {
            *cached = Some(status);
        }
        Ok(status)
    }
    /// Explicit low-level escape hatch; normal SDK handles still enforce session scope.
    pub async fn request_raw(
        &self,
        operation: u16,
        shape: &ValueType,
        value: &Value,
    ) -> Result<Envelope> {
        self.control(operation, shape, value).await
    }
    pub fn handle(&self) -> u64 {
        self.0.handle
    }
    pub fn context_id(&self) -> WorldId {
        self.0.id
    }
    pub(crate) fn inner(&self) -> Result<Arc<Inner>> {
        let inner = self.0.inner.upgrade().ok_or(Error::Closed)?;
        inner.ensure()?;
        Ok(inner)
    }
    pub(crate) fn with_metadata<T>(&self, action: impl FnOnce(&World) -> Result<T>) -> Result<T> {
        self.inner()?;
        let metadata = self.0.metadata.lock().map_err(|_| Error::Closed)?;
        action(&metadata)
    }
    pub(crate) async fn control(
        &self,
        operation: u16,
        shape: &ValueType,
        value: &Value,
    ) -> Result<Envelope> {
        let inner = self.inner()?;
        let reply = inner
            .peer
            .request(Some(self.handle()), operation, shape, value)
            .await?;
        check(&inner.peer, &reply)?;
        Ok(reply)
    }
    pub(crate) fn decode(&self, reply: &Envelope, shape: &ValueType) -> Result<Value> {
        self.inner()?
            .peer
            .protocol()
            .decode_body(shape, &reply.body)
            .map_err(|_| Error::Protocol)
    }
    pub fn reflection(&self) -> Result<Vec<SchemaPackage>> {
        self.with_metadata(|world| Ok(world.packages().cloned().collect()))
    }
    pub fn entity(&self, id: u64) -> Result<EntityHandle> {
        self.with_metadata(|world| {
            Ok(world.entity_address(EntityId::from_u64(id).ok_or(Error::Value)?))
        })
    }
    pub fn blob(&self, key: Vec<u8>) -> Result<crate::data::BlobRef> {
        self.with_metadata(|world| Ok(world.blob_reference(key)))
    }
    pub fn behaviour_address(
        &self,
        entity: EntityHandle,
        concrete: &str,
    ) -> Result<crate::data::BehaviourRef> {
        self.with_metadata(|world| Ok(world.behaviour_address(entity, concrete)?))
    }
    pub fn service_address(&self, concrete: &str) -> Result<crate::data::ServiceRef> {
        self.with_metadata(|world| Ok(world.service_reference(concrete)?))
    }
    pub fn check_entity(&self, entity: EntityHandle) -> Result<()> {
        self.inner()?;
        if entity.world() != self.0.id {
            Err(Error::Context)
        } else {
            Ok(())
        }
    }
    pub fn check_type(&self, id: &str, fingerprint: &str) -> Result<()> {
        self.with_metadata(|world| {
            let package = id.split_once('/').map(|(p, _)| p).ok_or(Error::Value)?;
            if world
                .package(package)
                .is_none_or(|p| p.fingerprint() != fingerprint)
            {
                return Err(Error::Schema(id.into()));
            }
            if world.declaration(id).is_none()
                && !id.rsplit_once('/').is_some_and(|(owner, name)| {
                    world
                        .declaration(owner)
                        .is_some_and(|d| d.members.iter().any(|m| m.name == name))
                })
            {
                return Err(Error::Schema(id.into()));
            }
            Ok(())
        })
    }
    pub fn component_type<T: Component>(&self) -> Result<crate::data::ComponentType> {
        self.check_type(T::TYPE_ID, T::PACKAGE_FINGERPRINT)?;
        self.component_type_dynamic(T::TYPE_ID)
    }
    pub fn component_type_dynamic(&self, id: &str) -> Result<crate::data::ComponentType> {
        self.with_metadata(|world| Ok(world.component_type(id)?))
    }
    /// Resolve an exact relationship type for use in structural query paths.
    pub fn relationship_type(&self, id: &str) -> Result<crate::data::RelationshipType> {
        self.with_metadata(|world| Ok(world.relationship_type(id)?))
    }
    pub(crate) fn fingerprint(&self, id: &str) -> Result<String> {
        self.with_metadata(|world| {
            let package = id.split_once('/').map(|(p, _)| p).ok_or(Error::Value)?;
            Ok(world
                .package(package)
                .ok_or_else(|| Error::Schema(id.into()))?
                .fingerprint()
                .into())
        })
    }
    pub async fn create_entity(&self) -> Result<EntityHandle> {
        let reply = self
            .control(op::CREATE_ENTITY, &types(vec![]), &tuple(vec![]))
            .await?;
        let id = protocol::u64_value(Some(self.decode(&reply, &primitive("u64"))?))
            .map_err(|_| Error::Protocol)?;
        self.entity(id)
    }
    pub async fn get_or_create_entity(
        &self,
        key: &str,
        existing: Option<EntityHandle>,
    ) -> Result<EntityHandle> {
        if let Some(entity) = existing {
            self.check_entity(entity)?;
        }
        let reply = self
            .control(
                op::GET_OR_CREATE_ENTITY,
                &types(vec![text(), primitive("u64")]),
                &tuple(vec![
                    Value::String(key.into()),
                    Value::U64(existing.map_or(0, |entity| entity.id().to_u64())),
                ]),
            )
            .await?;
        let id = protocol::u64_value(Some(self.decode(&reply, &primitive("u64"))?))
            .map_err(|_| Error::Protocol)?;
        self.entity(id)
    }
    pub async fn ensure_schema(&self, sources: &[crate::SchemaSource<'_>]) -> Result<()> {
        let rows = sources
            .iter()
            .map(|source| {
                tuple(vec![
                    Value::String(source.package.into()),
                    Value::String(source.fingerprint.into()),
                    Value::String(source.source.into()),
                ])
            })
            .collect();
        self.control(
            op::ENSURE_SCHEMAS,
            &types(vec![list(types(vec![text(), text(), text()]))]),
            &tuple(vec![Value::List(rows)]),
        )
        .await?;
        self.refresh().await
    }
    pub async fn delete_entity(&self, entity: EntityHandle) -> Result<()> {
        self.check_entity(entity)?;
        self.control(
            op::DELETE_ENTITY,
            &types(vec![primitive("u64")]),
            &tuple(vec![Value::U64(entity.id().to_u64())]),
        )
        .await?;
        Ok(())
    }
    pub async fn get_dynamic(
        &self,
        entity: EntityHandle,
        id: &str,
    ) -> Result<ComponentRead<Value>> {
        self.check_entity(entity)?;
        let fingerprint = self.fingerprint(id)?;
        let reply = self
            .control(
                op::GET_COMPONENT,
                &types(vec![primitive("u64"), text(), text()]),
                &tuple(vec![
                    Value::U64(entity.id().to_u64()),
                    Value::String(id.into()),
                    Value::String(fingerprint),
                ]),
            )
            .await?;
        let mut fields = crate::values::elements(
            self.decode(&reply, &types(vec![option_type(bytes()), bytes()]))?,
        )?
        .into_iter();
        let value = match fields.next() {
            Some(Value::Option(value)) => value
                .map(|v| protocol::bytes_value(Some(*v)).map_err(|_| Error::Protocol))
                .transpose()?,
            _ => return Err(Error::Protocol),
        };
        let token = protocol::bytes_value(fields.next()).map_err(|_| Error::Protocol)?;
        let value = value
            .map(|bytes| {
                self.with_metadata(|world| {
                    Ok(world
                        .value_codec(self.0.encoding)?
                        .decode_component(&world.component_type(id)?, &bytes)?)
                })
            })
            .transpose()?;
        Ok(ComponentRead {
            value,
            revision: Revision {
                world: self.0.id,
                entity: entity.id(),
                component: id.into(),
                token,
            },
        })
    }
    pub async fn get<T: Component>(&self, entity: EntityHandle) -> Result<ComponentRead<T>> {
        self.check_type(T::TYPE_ID, T::PACKAGE_FINGERPRINT)?;
        let read = self.get_dynamic(entity, T::TYPE_ID).await?;
        Ok(ComponentRead {
            value: read.value.map(T::from_value).transpose()?,
            revision: read.revision,
        })
    }
    pub async fn set<T: Component>(&self, entity: EntityHandle, value: &T) -> Result<()> {
        self.check_type(T::TYPE_ID, T::PACKAGE_FINGERPRINT)?;
        self.set_dynamic(entity, T::TYPE_ID, &value.to_value(), None)
            .await
    }
    pub async fn compare_set<T: Component>(
        &self,
        entity: EntityHandle,
        value: &T,
        revision: &Revision,
    ) -> Result<()> {
        self.check_type(T::TYPE_ID, T::PACKAGE_FINGERPRINT)?;
        self.set_dynamic(entity, T::TYPE_ID, &value.to_value(), Some(revision))
            .await
    }
    pub async fn set_dynamic(
        &self,
        entity: EntityHandle,
        id: &str,
        value: &Value,
        revision: Option<&Revision>,
    ) -> Result<()> {
        self.check_entity(entity)?;
        let token = self.revision(entity, id, revision)?;
        let fingerprint = self.fingerprint(id)?;
        let encoded = self.with_metadata(|world| {
            Ok(world
                .value_codec(self.0.encoding)?
                .encode_component(&world.component_type(id)?, value)?)
        })?;
        self.control(
            op::SET_COMPONENT,
            &types(vec![
                primitive("u64"),
                text(),
                text(),
                bytes(),
                option_type(bytes()),
            ]),
            &tuple(vec![
                Value::U64(entity.id().to_u64()),
                Value::String(id.into()),
                Value::String(fingerprint),
                Value::Bytes(encoded),
                protocol::optional(token.map(Value::Bytes)),
            ]),
        )
        .await?;
        Ok(())
    }
    fn revision(
        &self,
        entity: EntityHandle,
        id: &str,
        revision: Option<&Revision>,
    ) -> Result<Option<Vec<u8>>> {
        revision
            .map(|revision| {
                if revision.world != self.0.id
                    || revision.entity != entity.id()
                    || revision.component != id
                {
                    return Err(Error::Context);
                }
                Ok(revision.token.clone())
            })
            .transpose()
    }
    pub async fn remove<T: Component>(
        &self,
        entity: EntityHandle,
        revision: Option<&Revision>,
    ) -> Result<bool> {
        self.check_type(T::TYPE_ID, T::PACKAGE_FINGERPRINT)?;
        self.check_entity(entity)?;
        let token = self.revision(entity, T::TYPE_ID, revision)?;
        let reply = self
            .control(
                op::REMOVE_COMPONENT,
                &types(vec![primitive("u64"), text(), text(), option_type(bytes())]),
                &tuple(vec![
                    Value::U64(entity.id().to_u64()),
                    Value::String(T::TYPE_ID.into()),
                    Value::String(T::PACKAGE_FINGERPRINT.into()),
                    protocol::optional(token.map(Value::Bytes)),
                ]),
            )
            .await?;
        match self.decode(&reply, &primitive("bool"))? {
            Value::Bool(v) => Ok(v),
            _ => Err(Error::Protocol),
        }
    }
    pub fn callable(&self, concrete: &str, entity: Option<EntityHandle>) -> Result<Callable> {
        if let Some(entity) = entity {
            self.check_entity(entity)?;
        }
        self.with_metadata(|world| {
            let ty = world.executable_type(concrete)?;
            if ty.kind()
                != if entity.is_some() {
                    DeclarationKind::Behaviour
                } else {
                    DeclarationKind::Service
                }
            {
                return Err(Error::Schema(concrete.into()));
            }
            Ok(())
        })?;
        Ok(Callable {
            world: self.clone(),
            entity,
            concrete: concrete.into(),
        })
    }
    pub async fn attach(&self, entity: EntityHandle, concrete: &str) -> Result<()> {
        self.check_entity(entity)?;
        self.control(
            op::ATTACH_BEHAVIOUR,
            &types(vec![primitive("u64"), text()]),
            &tuple(vec![
                Value::U64(entity.id().to_u64()),
                Value::String(concrete.into()),
            ]),
        )
        .await?;
        Ok(())
    }
    pub async fn declare_service(&self, concrete: &str) -> Result<()> {
        self.control(
            op::DECLARE_SINGLETON,
            &types(vec![primitive("u8"), text()]),
            &tuple(vec![Value::U8(0), Value::String(concrete.into())]),
        )
        .await?;
        Ok(())
    }
    pub async fn declare_system(&self, concrete: &str) -> Result<()> {
        self.control(
            op::DECLARE_SINGLETON,
            &types(vec![primitive("u8"), text()]),
            &tuple(vec![Value::U8(1), Value::String(concrete.into())]),
        )
        .await?;
        Ok(())
    }
    pub async fn lifecycle(&self, action: LifecycleAction) -> Result<LifecycleStatus> {
        let reply = self
            .control(
                op::LIFECYCLE,
                &types(vec![primitive("u8")]),
                &tuple(vec![Value::U8(action as u8)]),
            )
            .await?;
        self.lifecycle_reply(&reply)
    }
    pub async fn ready(&self) -> Result<()> {
        let status = if self
            .inner()?
            .peer
            .capabilities()
            .contains(&crate::Capability::Read)
        {
            self.lifecycle(LifecycleAction::Inspect).await?
        } else {
            self.cached_lifecycle()?.ok_or(Error::Context)?
        };
        let request = Value::U64(status.generation);
        self.control(
            op::REPORT_LIFECYCLE,
            &types(vec![primitive("u64"), primitive("u8"), text()]),
            &tuple(vec![request, Value::U8(1), Value::String(String::new())]),
        )
        .await?;
        Ok(())
    }
    pub fn encode_value<T: SdkValue>(&self, value: &T) -> Result<Vec<u8>> {
        T::validate_schema(self)?;
        self.with_metadata(|world| {
            Ok(world
                .call_value_codec(self.0.encoding)?
                .encode(&T::value_type(), &value.to_value())?)
        })
    }
    pub fn decode_value<T: SdkValue>(&self, bytes: &[u8]) -> Result<T> {
        T::validate_schema(self)?;
        let value = self.with_metadata(|world| {
            Ok(world
                .call_value_codec(self.0.encoding)?
                .decode(&T::value_type(), bytes)?
                .value)
        })?;
        T::from_value(value)
    }
    pub async fn query(&self, query: &Query) -> Result<Vec<QueryRow<Value>>> {
        let body = self.query_body(query)?;
        let reply = self
            .control(op::QUERY, &protocol::query_type(), &body)
            .await?;
        self.query_rows(query, self.decode(&reply, &protocol::query_result_type())?)
    }
    pub async fn query_components<T: Component>(
        &self,
        filter: EntityFilter,
    ) -> Result<Vec<(EntityHandle, Option<T>)>> {
        let query = Query {
            filter,
            project: vec![self.component_type::<T>()?],
            related: vec![],
        };
        self.query(&query)
            .await?
            .into_iter()
            .map(|mut row| {
                Ok((
                    row.entity,
                    row.components
                        .pop()
                        .flatten()
                        .map(T::from_value)
                        .transpose()?,
                ))
            })
            .collect()
    }
    pub async fn subscribe_query(
        &self,
        query: &Query,
    ) -> Result<(crate::SubscriptionId, Vec<QueryRow<Value>>)> {
        let reply = self
            .control(
                op::SUBSCRIBE_QUERY,
                &protocol::query_type(),
                &self.query_body(query)?,
            )
            .await?;
        let mut fields = crate::values::elements(self.decode(
            &reply,
            &protocol::subscription_snapshot_type(protocol::query_result_type()),
        )?)?
        .into_iter();
        let id = protocol::u64_value(fields.next()).map_err(|_| Error::Protocol)?;
        let _sequence = fields.next();
        Ok((
            crate::SubscriptionId {
                world: self.0.id,
                id,
            },
            self.query_rows(query, fields.next().ok_or(Error::Protocol)?)?,
        ))
    }
    pub async fn unsubscribe(&self, subscription: &crate::SubscriptionId) -> Result<()> {
        if subscription.world != self.0.id {
            return Err(Error::Context);
        }
        self.control(
            op::UNSUBSCRIBE,
            &types(vec![primitive("u64")]),
            &tuple(vec![Value::U64(subscription.id)]),
        )
        .await?;
        Ok(())
    }
    fn query_body(&self, query: &Query) -> Result<Value> {
        let mut columns = Vec::new();
        for column in &query.project {
            if column.world() != self.0.id {
                return Err(Error::Context);
            }
            columns.push(tuple(vec![
                Value::String(column.id().into()),
                Value::String(self.fingerprint(column.id())?),
            ]));
        }
        let mut related = Vec::new();
        for condition in &query.related {
            let mut path = Vec::new();
            for step in &condition.path {
                if step.relationship.world() != self.0.id {
                    return Err(Error::Context);
                }
                path.push(tuple(vec![
                    Value::String(step.relationship.id().into()),
                    Value::Bool(step.direction == QueryDirection::Incoming),
                ]));
            }
            related.push(tuple(vec![
                Value::List(path),
                self.filter(&condition.target)?,
            ]));
        }
        Ok(tuple(vec![
            self.filter(&query.filter)?,
            Value::List(columns),
            Value::List(related),
        ]))
    }
    fn filter(&self, filter: &EntityFilter) -> Result<Value> {
        let predicates = |values: &[Presence]| -> Result<Value> {
            Ok(Value::List(
                values
                    .iter()
                    .map(|value| {
                        let (kind, id) = match value {
                            Presence::Component(ty) => {
                                if ty.world() != self.0.id {
                                    return Err(Error::Context);
                                }
                                (0, ty.id())
                            }
                            Presence::Behaviour(ty) => {
                                if ty.world() != self.0.id {
                                    return Err(Error::Context);
                                }
                                (1, ty.id())
                            }
                            Presence::Interface(id) => (2, id.as_str()),
                        };
                        Ok(tuple(vec![Value::U8(kind), Value::String(id.into())]))
                    })
                    .collect::<Result<_>>()?,
            ))
        };
        let ids = filter
            .entities
            .as_ref()
            .map(|ids| {
                ids.iter()
                    .map(|entity| {
                        self.check_entity(*entity)?;
                        Ok(Value::U64(entity.id().to_u64()))
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        Ok(tuple(vec![
            predicates(&filter.all)?,
            predicates(&filter.any)?,
            predicates(&filter.none)?,
            protocol::optional(ids.map(Value::List)),
        ]))
    }
    fn query_rows(&self, query: &Query, value: Value) -> Result<Vec<QueryRow<Value>>> {
        let mut fields = crate::values::elements(value)?.into_iter();
        let columns = protocol::into_list(fields.next().ok_or(Error::Protocol)?)
            .map_err(|_| Error::Protocol)?;
        if columns.len() != query.project.len() {
            return Err(Error::Protocol);
        }
        for (column, expected) in columns.into_iter().zip(&query.project) {
            let mut parts = crate::values::elements(column)?.into_iter();
            if protocol::text_value(parts.next()).map_err(|_| Error::Protocol)? != expected.id()
                || protocol::text_value(parts.next()).map_err(|_| Error::Protocol)?
                    != self.fingerprint(expected.id())?
            {
                return Err(Error::Protocol);
            }
        }
        let rows = protocol::into_list(fields.next().ok_or(Error::Protocol)?)
            .map_err(|_| Error::Protocol)?;
        let mut seen = BTreeSet::new();
        rows.into_iter()
            .map(|row| {
                let mut parts = crate::values::elements(row)?.into_iter();
                let id = protocol::u64_value(parts.next()).map_err(|_| Error::Protocol)?;
                if !seen.insert(id) {
                    return Err(Error::Protocol);
                }
                let values = protocol::into_list(parts.next().ok_or(Error::Protocol)?)
                    .map_err(|_| Error::Protocol)?;
                if values.len() != query.project.len() {
                    return Err(Error::Protocol);
                }
                let components = values
                    .into_iter()
                    .zip(&query.project)
                    .map(|(value, column)| match value {
                        Value::Option(value) => value
                            .map(|value| {
                                let bytes = protocol::bytes_value(Some(*value))
                                    .map_err(|_| Error::Protocol)?;
                                self.with_metadata(|world| {
                                    Ok(world
                                        .value_codec(self.0.encoding)?
                                        .decode_component(column, &bytes)?)
                                })
                            })
                            .transpose(),
                        _ => Err(Error::Protocol),
                    })
                    .collect::<Result<_>>()?;
                Ok(QueryRow {
                    entity: self.entity(id)?,
                    components,
                })
            })
            .collect()
    }
}
impl Callable {
    pub fn world(&self) -> &RemoteWorld {
        &self.world
    }
    pub fn concrete(&self) -> &str {
        &self.concrete
    }
    pub fn entity(&self) -> Option<EntityHandle> {
        self.entity
    }
    pub fn expect<T: binding::SchemaType>(&self) -> Result<()> {
        self.world.check_type(T::TYPE_ID, T::PACKAGE_FINGERPRINT)?;
        self.world.with_metadata(|world| {
            let mut pending = vec![self.concrete.as_str()];
            let mut seen = BTreeSet::new();
            while let Some(id) = pending.pop() {
                if !seen.insert(id) {
                    continue;
                }
                if id == T::TYPE_ID {
                    return Ok(());
                }
                let declaration = world
                    .declaration(id)
                    .ok_or_else(|| Error::Schema(id.into()))?;
                pending.extend(declaration.implements.iter().map(String::as_str));
            }
            Err(Error::Schema(T::TYPE_ID.into()))
        })
    }
    pub async fn start(
        &self,
        method: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<DynamicCall> {
        let (schema, encoded, streaming) = self.world.with_metadata(|world| {
            let schema = MethodSchema::resolve(world, &self.concrete, method)
                .map_err(|_| Error::Method(method.into()))?;
            let streaming = !schema
                .stream_elements(world)
                .map_err(|_| Error::Value)?
                .is_empty();
            let encoded = world
                .call_value_codec(self.world.0.encoding)?
                .encode(&schema.parameters, &arguments)?;
            Ok((schema, encoded, streaming))
        })?;
        let invocation = Invocation {
            target: if self.entity.is_some() { 0 } else { 1 },
            entity: self.entity.map(|e| e.id().to_u64()),
            concrete: self.concrete.clone(),
            fingerprint: self.world.fingerprint(&self.concrete)?,
            method: method.into(),
            arguments: encoded,
            timeout,
        };
        let request = self
            .world
            .inner()?
            .peer
            .start_invocation(self.world.handle(), &invocation)
            .await?;
        Ok(DynamicCall {
            world: self.world.clone(),
            id: request.id,
            request: Some(request),
            early_reply: None,
            result: schema.result,
            streaming,
            scope: None,
        })
    }
    pub async fn call(
        &self,
        method: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<CallOutput<Value>> {
        self.start(method, arguments, timeout).await?.wait().await
    }
}
pub(crate) fn check(peer: &crate::wire::Peer, reply: &Envelope) -> Result<()> {
    match reply.kind {
        Kind::Reply => Ok(()),
        Kind::Error => {
            let mut fields = crate::values::elements(
                peer.protocol()
                    .decode_body(&types(vec![text(), text()]), &reply.body)
                    .map_err(|_| Error::Protocol)?,
            )?
            .into_iter();
            Err(Error::Remote {
                code: protocol::text_value(fields.next()).map_err(|_| Error::Protocol)?,
                message: protocol::text_value(fields.next()).map_err(|_| Error::Protocol)?,
            })
        }
        _ => Err(Error::Protocol),
    }
}
