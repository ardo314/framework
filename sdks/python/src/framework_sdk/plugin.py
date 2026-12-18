"""Native plugin lifecycle over one explicitly selected world/session."""

from __future__ import annotations

import asyncio
from contextlib import AsyncExitStack
from dataclasses import dataclass, field
import os
from typing import Awaitable, Callable

from .client import Capability, Client, Config
from .errors import RemoteError, ValueError
from .execution import Registration
from .world import PluginState, World


@dataclass(frozen=True)
class PluginBinding:
    """A generated concrete implementation and its registration adapter."""

    type_id: str
    _register: Callable[[World], Awaitable[Registration]] = field(repr=False)

    async def register(self, world: World) -> Registration:
        return await self._register(world)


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
                   os.environ["FRAMEWORK_CREDENTIAL"], int(os.environ.get("FRAMEWORK_WORLD", "1")))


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

        async def ready() -> None:
            try:
                await world.ready()
            except RemoteError as error:
                # The next lifecycle notification supplies the newer generation.
                if error.code != "stale_lifecycle":
                    raise

        await ready()
        while stop is None or not stop.is_set():
            notification = asyncio.create_task(client.next_notification())
            stopping = asyncio.create_task(stop.wait()) if stop is not None else None
            pending = [notification] if stopping is None else [notification, stopping]
            try:
                await asyncio.wait(pending, return_when=asyncio.FIRST_COMPLETED)
                if stopping is not None and stopping.done():
                    return
                notice = await notification
                if notice.world == selected.world and notice.operation == 100:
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


def run_plugin(*bindings: PluginBinding, config: PluginConfig | None = None) -> None:
    """Run the native plugin from a synchronous entry point until Ctrl+C."""
    try:
        asyncio.run(serve_plugin(*bindings, config=config))
    except KeyboardInterrupt:
        pass
