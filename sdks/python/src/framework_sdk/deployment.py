"""Registration health checks for native plugin deployments."""

import argparse
import asyncio
import os

from .client import Capability, Client
from .plugin import credential_from_env
from .world import Availability


async def check(url: str, world_id: int, type_id: str) -> None:
    async with await Client.connect(url, credential_from_env(), [Capability.READ]) as client:
        world = await client.world(world_id)
        instances = await world.instances()
        if any(item.address.type_id == type_id and item.availability == Availability.AVAILABLE
               for item in instances.behaviours):
            return
        if any(item.type_id == type_id and item.availability == Availability.AVAILABLE
               for item in (*instances.services, *instances.systems)):
            return
        raise SystemExit("implementation unavailable")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("type_id")
    parser.add_argument("--url", default=os.environ.get("FRAMEWORK_URL", "http://127.0.0.1:7760/v2/sessions"))
    parser.add_argument("--world", type=int, default=int(os.environ.get("FRAMEWORK_WORLD", "1")))
    args = parser.parse_args()
    asyncio.run(check(args.url, args.world, args.type_id))
