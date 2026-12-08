use crate::{Callable, Error, RemoteWorld, Result, SdkHost, SdkValue, Value, binding};
use framework_runtime_core::WorldId;
use framework_transport::{
    EventSource,
    protocol::{self, Envelope, Kind, op, tuple, types},
};
use std::marker::PhantomData;

#[derive(Debug)]
pub struct Notification {
    pub frame: Envelope,
    pub(crate) session: Vec<u8>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionId {
    pub(crate) world: WorldId,
    pub(crate) id: u64,
}
impl SubscriptionId {
    pub fn raw(&self) -> u64 {
        self.id
    }
}
pub struct EventSubscription<E: binding::Event<SdkHost>> {
    target: Callable,
    id: SubscriptionId,
    sequence: u64,
    ended: bool,
    marker: PhantomData<fn() -> E>,
}
impl RemoteWorld {
    /// Decodes a notification only in its original SDK session/world context.
    pub fn decode_notification(
        &self,
        notification: &Notification,
        shape: &crate::ValueType,
    ) -> Result<Value> {
        let inner = self.inner()?;
        if notification.session != inner.peer.session_id()
            || notification.frame.world != Some(self.handle())
            || notification.frame.kind != Kind::Notification
        {
            return Err(Error::Context);
        }
        self.decode(&notification.frame, shape)
    }
    pub fn encode_dynamic(&self, ty: &crate::ValueType, value: &Value) -> Result<Vec<u8>> {
        self.with_metadata(|world| Ok(world.value_codec(self.0.encoding)?.encode(ty, value)?))
    }
    pub fn decode_dynamic(&self, ty: &crate::ValueType, value: &[u8]) -> Result<Value> {
        self.with_metadata(|world| Ok(world.value_codec(self.0.encoding)?.decode(ty, value)?))
    }
}
impl Callable {
    fn event_source<E: binding::Event<SdkHost>>(&self) -> Result<EventSource> {
        self.expect::<E::Owner>()?;
        Ok(EventSource {
            target: if self.entity().is_some() { 0 } else { 1 },
            entity: self.entity().map(|e| e.id().to_u64()),
            concrete: self.concrete().into(),
            fingerprint: self.world().fingerprint(self.concrete())?,
            contract: <E::Owner as binding::SchemaType>::TYPE_ID.into(),
            contract_fingerprint: <E::Owner as binding::SchemaType>::PACKAGE_FINGERPRINT.into(),
            event: E::NAME.into(),
        })
    }
    pub async fn publish<E: binding::Event<SdkHost>>(&self, payload: &E::Payload) -> Result<()>
    where
        E::Payload: SdkValue,
    {
        let source = self.event_source::<E>()?;
        let bytes = self.world().with_metadata(|world| {
            source
                .encode_payload(world, &payload.to_value(), self.world().0.encoding)
                .map_err(|_| Error::Value)
        })?;
        self.world()
            .control(
                op::PUBLISH_EVENT,
                &protocol::publish_event_type(),
                &tuple(vec![source.value(), Value::Bytes(bytes)]),
            )
            .await?;
        Ok(())
    }
    pub async fn subscribe<E: binding::Event<SdkHost>>(&self) -> Result<EventSubscription<E>>
    where
        E::Payload: SdkValue,
    {
        let source = self.event_source::<E>()?;
        let reply = self
            .world()
            .control(
                op::SUBSCRIBE_EVENT,
                &protocol::event_source_type(),
                &source.value(),
            )
            .await?;
        let mut fields = crate::values::elements(
            self.world()
                .decode(&reply, &protocol::subscription_snapshot_type(types(vec![])))?,
        )?
        .into_iter();
        let id = protocol::u64_value(fields.next()).map_err(|_| Error::Protocol)?;
        Ok(EventSubscription {
            target: self.clone(),
            id: SubscriptionId {
                world: self.world().context_id(),
                id,
            },
            sequence: 0,
            ended: false,
            marker: PhantomData,
        })
    }
}
impl<E: binding::Event<SdkHost>> EventSubscription<E>
where
    E::Payload: SdkValue,
{
    pub fn id(&self) -> &SubscriptionId {
        &self.id
    }
    pub async fn unsubscribe(self) -> Result<()> {
        self.target.world().unsubscribe(&self.id).await
    }
    pub fn decode(&mut self, notification: &Notification) -> Result<Option<E::Payload>> {
        if self.ended {
            return Err(Error::SubscriptionEnded("closed".into()));
        }
        if notification.frame.world != Some(self.target.world().handle()) {
            return Ok(None);
        }
        if notification.frame.operation == op::SUBSCRIPTION_ENDED {
            let mut fields = crate::values::elements(
                self.target
                    .world()
                    .decode_notification(notification, &protocol::subscription_ended_type())?,
            )?
            .into_iter();
            let id = protocol::u64_value(fields.next()).map_err(|_| Error::Protocol)?;
            if id != self.id.id {
                return Ok(None);
            }
            self.ended = true;
            let _sequence = fields.next();
            let code = protocol::text_value(fields.next()).map_err(|_| Error::Protocol)?;
            return Err(Error::SubscriptionEnded(code));
        }
        if notification.frame.operation != op::APPLICATION_EVENT {
            return Ok(None);
        }
        let mut fields = crate::values::elements(
            self.target
                .world()
                .decode_notification(notification, &protocol::event_notification_type())?,
        )?
        .into_iter();
        let id = protocol::u64_value(fields.next()).map_err(|_| Error::Protocol)?;
        if id != self.id.id {
            return Ok(None);
        }
        let sequence = protocol::u64_value(fields.next()).map_err(|_| Error::Protocol)?;
        if self.sequence.checked_add(1) != Some(sequence) {
            self.ended = true;
            return Err(Error::SubscriptionEnded("sequence_gap".into()));
        }
        let bytes = protocol::bytes_value(fields.next()).map_err(|_| Error::Protocol)?;
        let source = self.target.event_source::<E>()?;
        let value = self.target.world().with_metadata(|world| {
            source
                .decode_payload(world, &bytes, self.target.world().0.encoding)
                .map_err(|_| Error::Value)
        })?;
        let payload = E::Payload::from_value(value)?;
        self.sequence = sequence;
        Ok(Some(payload))
    }
}
