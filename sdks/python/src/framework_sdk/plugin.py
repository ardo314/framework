"""Native plugin lifecycle over one explicitly selected world/session."""

from __future__ import annotations

import asyncio
from contextlib import AsyncExitStack
from dataclasses import dataclass, field
import os
from pathlib import Path
from typing import Awaitable, Callable, Protocol, TYPE_CHECKING

from .client import Capability, Client, Config
from .errors import RemoteError, ValueError
from .execution import Registration
from .world import PluginState, World

if TYPE_CHECKING:
    from .execution import CallContext
    from .values import Entity

Handler = Callable[["CallContext", str, tuple[object, ...]], Awaitable[object]]


@dataclass(frozen=True)
class PluginBinding:
    """A generated concrete implementation and its registration adapter."""

    type_id: str
    _register: Callable[[World], Awaitable[Registration]] = field(repr=False)
    _handler: Callable[[World], Handler] | None = field(default=None, repr=False)

    async def register(self, world: World) -> Registration:
        return await self._register(world)

    def handler_for(self, world: World) -> Handler:
        if self._handler is None:
            raise ValueError("expected a generated instance binding")
        return self._handler(world)


class PluginImplementation(Protocol):
    def framework_binding(self) -> PluginBinding: ...


class AttachedPlugins:
    """One connection's imperative implementation ownership and entity dispatch."""

    def __init__(self, client: Client) -> None:
        self.client = client
        self.lock = asyncio.Lock()
        self.entries: dict[tuple[int, str], tuple[dict[int | None, tuple[PluginImplementation | PluginBinding, Handler]], Registration]] = {}
        self.running = False

    async def attach(self, world: World, kind: str, implementation: PluginImplementation | PluginBinding,
                     entity: Entity | None = None) -> None:
        binding = implementation if isinstance(implementation, PluginBinding) else implementation.framework_binding()
        handler = binding.handler_for(world)
        if (kind == "behaviour") != (entity is not None) or (entity is not None and entity.scope is not world.scope):
            raise ValueError("implementation entity/world mismatch")
        identity = entity.id if entity is not None else None
        key = (world.scope.world, binding.type_id)
        async with self.lock:
            if self.running:
                raise ValueError("attach implementations before running the plugin")
            previous = self.entries.get(key)
            handlers = previous[0] if previous is not None else {}
            if identity in handlers:
                if handlers[identity][0] is implementation:
                    return
                raise ValueError("implementation already attached to this entity or singleton")
            if entity is not None:
                await world.attach_behaviour(entity, binding.type_id)
            elif kind == "service":
                await world.declare_service(binding.type_id)
            else:
                await world.declare_system(binding.type_id)
            handlers[identity] = (implementation, handler)
            if previous is None:
                async def dispatch(context: CallContext, method: str, arguments: tuple[object, ...]) -> object:
                    target = handlers.get(context.entity.id if context.entity is not None else None)
                    if target is None:
                        raise LookupError("no local implementation for this entity")
                    return await target[1](context, method, arguments)

                registration = await world.register(binding.type_id, dispatch)
                self.entries[key] = (handlers, registration)

    async def run(self, stop: asyncio.Event | None = None) -> None:
        async with self.lock:
            if self.running or not self.entries:
                raise ValueError("expected attached implementations before running")
            self.running = True
        worlds = {registration.world.scope.world: registration.world for _, registration in self.entries.values()}
        try:
            await _wait_ready(self.client, worlds, stop)
        finally:
            try:
                for _, registration in reversed(tuple(self.entries.values())):
                    await registration.unregister()
            finally:
                self.entries.clear()
                await self.client.close()


async def _wait_ready(client: Client, worlds: dict[int, World], stop: asyncio.Event | None) -> None:
    for world in worlds.values():
        try:
            await world.ready()
        except RemoteError as error:
            if error.code != "stale_lifecycle":
                raise
    while stop is None or not stop.is_set():
        notification = asyncio.create_task(client.next_notification())
        stopping = asyncio.create_task(stop.wait()) if stop is not None else None
        pending = [notification] if stopping is None else [notification, stopping]
        try:
            await asyncio.wait(pending, return_when=asyncio.FIRST_COMPLETED)
            if stopping is not None and stopping.done():
                return
            notice = await notification
            world = worlds.get(notice.world)
            if world is not None and notice.operation == 100:
                try:
                    await world.report_lifecycle(notice.lifecycle_status, PluginState.READY)
                except RemoteError as error:
                    if error.code != "stale_lifecycle":
                        raise
        finally:
            for task in pending:
                if not task.done():
                    task.cancel()
            await asyncio.gather(notification, return_exceptions=True)
            if stopping is not None:
                await asyncio.gather(stopping, return_exceptions=True)


@dataclass(frozen=True)
class PluginConfig:
    url: str
    credential: str = field(repr=False)
    world: int = 1
    capabilities: tuple[Capability, ...] = (Capability.READ, Capability.EXECUTE)
    client_config: Config = field(default_factory=Config)

    @classmethod
    def from_env(cls) -> PluginConfig:
        return cls(os.environ.get("FRAMEWORK_URL", "http://127.0.0.1:7760/v2/sessions"),
                   credential_from_env(), int(os.environ.get("FRAMEWORK_WORLD", "1")))


def credential_from_env() -> str:
    credential = os.environ.get("FRAMEWORK_CREDENTIAL")
    if credential is not None:
        return credential
    path = os.environ.get("FRAMEWORK_CREDENTIAL_FILE")
    if path is not None:
        return Path(path).read_text().strip()
    raise ValueError("FRAMEWORK_CREDENTIAL or FRAMEWORK_CREDENTIAL_FILE is required")


async def serve_plugin(*bindings: PluginBinding, config: PluginConfig | None = None,
                       stop: asyncio.Event | None = None) -> None:
    """Register all implementations, renew readiness and wait for stop or disconnect."""
    selected = config if config is not None else PluginConfig.from_env()
    if not bindings or len({binding.type_id for binding in bindings}) != len(bindings):
        raise ValueError("expected distinct plugin implementations")
    if not {Capability.READ, Capability.EXECUTE}.issubset(selected.capabilities):
        raise ValueError("plugin runner requires Read and Execute")

    async with AsyncExitStack() as stack:
        client = await stack.enter_async_context(await Client.connect(
            selected.url, selected.credential, selected.capabilities, config=selected.client_config))
        world = await client.world(selected.world)
        for binding in bindings:
            await stack.enter_async_context(await binding.register(world))

        await _wait_ready(client, {selected.world: world}, stop)


def run_plugin(*bindings: PluginBinding, config: PluginConfig | None = None) -> None:
    """Run the native plugin from a synchronous entry point until Ctrl+C."""
    try:
        asyncio.run(serve_plugin(*bindings, config=config))
    except KeyboardInterrupt:
        pass
