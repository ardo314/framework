"""Trusted Compose host action to activate a configured world after runtime health."""

import asyncio
import json
import os
from pathlib import Path

from framework_sdk import Capability, Client, LifecycleAction


async def main() -> None:
    world_id = int(os.environ.get("FRAMEWORK_WORLD", "1"))
    config = json.loads(Path("/data/runtime.local.json").read_text())
    credential = next(entry["token"] for entry in config["credentials"]
                      if entry["kind"] == "native" and world_id in entry["worlds"]
                      and {"read", "lifecycle"} <= set(entry["capabilities"]))
    async with await Client.connect(os.environ["FRAMEWORK_URL"], credential,
                                    [Capability.READ, Capability.LIFECYCLE]) as client:
        world = await client.world(world_id)
        await world.lifecycle(LifecycleAction.START)
        print(f"Host activated world {world_id}")


if __name__ == "__main__":
    asyncio.run(main())
