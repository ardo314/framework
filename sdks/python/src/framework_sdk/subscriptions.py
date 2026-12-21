"""Bounded per-feed delivery, explicit continuity loss and session-scoped ownership."""

import asyncio
from dataclasses import dataclass
from typing import Generic, Self, TypeVar

from .world import Instances
from .browse import BrowsePage, result as browse_result
from .values import Entity

from . import _cbor as cbor
from .errors import BusyError, ClosedError, ProtocolError, RemoteError, SubscriptionEnded
from .queries import QueryRow

T = TypeVar("T")


@dataclass(frozen=True)
class QueryChange(Generic[T]):
    sequence: int
    added: tuple[QueryRow[T], ...]
    removed: tuple[Entity, ...]
    updated: tuple[QueryRow[T], ...]


@dataclass(frozen=True)
class InstanceChange:
    sequence: int
    snapshot: Instances


@dataclass(frozen=True)
class BrowseChange:
    sequence: int
    snapshot: BrowsePage


@dataclass(frozen=True)
class ApplicationEvent(Generic[T]):
    sequence: int
    payload: T


class Subscription(Generic[T]):
    """Use async with or unsubscribe(); dropping a handle does not cancel its feed."""

    operation = 0
    code = "resync_required"

    def __init__(self, world):
        self.world = world
        self.id = None
        self.sequence = 0
        self.snapshot = None
        self._initialized = False
        self._ended = None
        self._queue = asyncio.Queue(world._client._config.subscription_capacity)
        self._cancel = None

    async def __aenter__(self) -> Self:
        self.world._client._check()
        return self

    async def __aexit__(self, *_: object) -> None:
        await self.unsubscribe()

    def __aiter__(self) -> Self:
        return self

    async def __anext__(self) -> T:
        return await self.next()

    async def next(self) -> T:
        if self._ended is not None:
            raise type(self._ended)(*self._error_args())
        value = await self._queue.get()
        if value is None:
            self._queue.put_nowait(None)
            raise type(self._ended)(*self._error_args())
        return value

    def _error_args(self):
        if isinstance(self._ended, SubscriptionEnded):
            return self._ended.code, self._ended.cause
        return (str(self._ended),)

    def _end(self, error):
        if self._ended is None:
            self._ended = error
            self.snapshot = None
            while not self._queue.empty():
                self._queue.get_nowait()
            self._queue.put_nowait(None)

    async def unsubscribe(self) -> bool:
        """Wait for the server cancellation fence; failures close uncertain ownership."""
        client = self.world._client
        if client._closed:
            return False
        if self._cancel is None:
            self._cancel = asyncio.create_task(self._unsubscribe(), name="framework-unsubscribe")
            self._cancel.add_done_callback(lambda task: None if task.cancelled() else task.exception())
        try:
            await asyncio.wait((self._cancel,))
            return self._cancel.result()
        except BaseException:
            await client.close()
            raise

    async def _unsubscribe(self):
        client = self.world._client
        try:
            result = cbor.boolean(await client._execution.control(25, self.world, [self.id]))
            client._subscriptions.entries.pop((self.world._scope.world, self.id), None)
            self._end(SubscriptionEnded("cancelled", "unsubscribe"))
            return result
        except BaseException:
            client._abort(ClosedError("subscription cancellation failed"))
            raise

    def _initial(self, body):
        raise NotImplementedError

    def _decode(self, body):
        raise NotImplementedError


class QuerySubscription(Subscription[QueryChange[T]]):
    operation = 102

    def __init__(self, world, columns, decoders, codec):
        super().__init__(world)
        self._plan = columns, decoders, codec

    def _initial(self, body):
        return self.world._query_result(body, *self._plan)

    def _decode(self, body):
        _, sequence, added, removed, updated = cbor.array(body, 5)
        added = self.world._query_rows(added, *self._plan)
        updated = self.world._query_rows(updated, *self._plan)
        removed = tuple(self.world._wire_entity(e) for e in cbor.array(removed))
        ids = [e.id for e in removed]
        if ids != sorted(set(ids)):
            raise ProtocolError("removed query roots must be unique and ascending")
        all_ids = [r.entity.id for r in added + updated] + ids
        if len(set(all_ids)) != len(all_ids):
            raise ProtocolError("overlapping query change categories")
        return QueryChange(sequence, added, removed, updated)


class InstanceSubscription(Subscription[InstanceChange]):
    operation = 103

    def _initial(self, body):
        return self.world._instances(body)

    def _decode(self, body):
        _, sequence, snapshot = cbor.array(body, 3)
        return InstanceChange(sequence, self.world._instances(snapshot))


class EventSubscription(Subscription[ApplicationEvent[T]]):
    operation = 105
    code = "event_gap"

    def __init__(self, source):
        super().__init__(source.world)
        self.source = source

    def _initial(self, body):
        cbor.array(body, 0)
        return None

    def _decode(self, body):
        _, sequence, payload = cbor.array(body, 3)
        return ApplicationEvent(sequence, self.source._decode(cbor.binary(payload)))


class BrowseSubscription(Subscription[BrowseChange]):
    operation = 112

    def __init__(self, world, request, codec):
        super().__init__(world)
        self._request, self._codec = request, codec

    def _initial(self, body):
        return browse_result(self._codec, self._request, body)

    def _decode(self, body):
        _, sequence, snapshot = cbor.array(body, 3)
        self.snapshot = self._initial(snapshot)
        return BrowseChange(sequence, self.snapshot)


class Subscriptions:
    def __init__(self, client):
        self.client = client
        self.entries = {}
        self.cancellations = {}

    async def start(self, feed, operation, body):
        self.client._check()
        if len(self.entries) >= self.client._config.max_subscriptions:
            raise BusyError("subscription table limit")
        # Installed under the send lock before the socket can produce a reply.
        def install(request_id):
            if len(self.entries) >= self.client._config.max_subscriptions:
                raise BusyError("subscription table limit")
            feed.id = request_id
            self.entries[(feed.world._scope.world, request_id)] = feed
        try:
            _, future = await self.client._start_request(feed.world._scope.world, operation, body, on_start=install)
            async with asyncio.timeout(self.client._config.request_timeout):
                await future
            return feed
        except RemoteError:
            raise  # An explicit rejection creates no server subscription.
        except BaseException:
            if feed.id is not None:
                await self.client.close()  # A sent, abandoned subscription has uncertain ownership.
            raise

    def request(self, world, operation, request_id, body):
        if operation == 25:
            self.cancellations[request_id] = (world, body[0])

    def reply(self, world, operation, request_id, body, failed):
        if operation == 25:
            key = self.cancellations.pop(request_id)
            if not failed:
                cbor.boolean(body)
                feed = self.entries.pop(key, None)
                if feed is not None:
                    feed._end(SubscriptionEnded("cancelled", "unsubscribe"))
            return
        if operation not in (23, 24, 26, 38):
            return
        feed = self.entries.get((world, request_id))
        if feed is None:
            raise ProtocolError("unknown subscription reply")
        if failed:
            self.entries.pop((world, request_id))
            return
        identity, sequence, snapshot = cbor.array(body, 3)
        if cbor.uint(identity) != request_id or cbor.uint(sequence) != 0:
            raise ProtocolError("subscription snapshot correlation mismatch")
        try:
            feed.snapshot = feed._initial(snapshot)
        except Exception as error:
            raise ProtocolError("invalid subscription snapshot") from error
        feed._initialized = True

    def notification(self, world, operation, body):
        cbor.array(body)
        if len(body) < 2:
            raise ProtocolError("invalid subscription notification")
        identity, sequence = cbor.uint(body[0]), cbor.uint(body[1])
        feed = self.entries.get((world, identity))
        if feed is None or not feed._initialized:
            raise ProtocolError("unknown or unacknowledged subscription")
        if operation == 104:
            _, _, code, cause = cbor.array(body, 4)
            if cbor.text(code) != feed.code or cbor.text(cause) not in ("slow_consumer", "observation_limit"):
                raise ProtocolError("invalid subscription terminal")
            if sequence < feed.sequence or (sequence == feed.sequence and sequence != (1 << 64) - 1):
                raise ProtocolError("invalid terminal sequence")
            self.entries.pop((world, identity))
            feed._end(SubscriptionEnded(code, cause))
            return
        if operation != feed.operation:
            raise ProtocolError("subscription kind mismatch")
        if feed._ended is not None:
            return  # Local overflow is awaiting its cancellation fence.
        if sequence != feed.sequence + 1:
            self._gap(feed, "sequence_gap")
            return
        try:
            value = feed._decode(body)
        except Exception as error:
            raise ProtocolError("invalid subscription payload") from error
        feed.sequence = sequence
        try:
            feed._queue.put_nowait(value)
        except asyncio.QueueFull:
            self._gap(feed, "local_slow_consumer")

    def _gap(self, feed, cause):
        feed._end(SubscriptionEnded(feed.code, cause))
        if feed._cancel is None:
            feed._cancel = asyncio.create_task(feed._unsubscribe(), name="framework-gap-unsubscribe")
            feed._cancel.add_done_callback(lambda task: None if task.cancelled() else task.exception())

    def disconnected(self):
        for feed in self.entries.values():
            feed._end(SubscriptionEnded(feed.code, "transport_disconnected"))
        self.entries.clear()
        self.cancellations.clear()
