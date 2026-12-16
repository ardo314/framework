// Runs from the temporary installed package. Only schema contracts are shared.
import { Client, HttpError, Stream, StreamError, WorldState } from "@framework/world-sdk";
import { registerStreaming, ready, publish } from "@framework/world-sdk/node";
import { test_typescript_conformance_v1_0_0 as schema } from "./compiled/generated.js";
const [url, token, handle] = process.argv.slice(2);
const client = await Client.connect(url, token, { capabilities: [0,1,3,5], maxPending: 1, maxTransfers: 1 });
const world = await client.world(BigInt(handle)), tasks = new Set(), waiters = new Set(), failures = [];
let held = false, calls = 0, produced = 0;
await registerStreaming(world, schema.worker.CONTRACT, {
  process: async (context, asset) => {
    calls++;
    await new schema.asset_state.Value({ content: asset.content, edition: asset.edition }).set(context.world, asset.entity);
    const verified = await new schema.checker.Client(context.world).verify(asset);
    let offset = 0;
    const deadline = performance.now() + 5000;
    while (true) {
      try {
        offset = 0;
        for await (const chunk of context.world.blobs.read(verified.content)) {
          if (!chunk.every((value, i) => value === verified.payload[offset + i])) throw Error("blob and nominal payload differ");
          offset += chunk.length;
        }
        break;
      } catch (error) {
        // Checkpoint publication can reserve blob storage; this retries only a read.
        if (!(error instanceof HttpError && error.status === 429) || performance.now() >= deadline) throw error;
        await new Promise(resolve => setTimeout(resolve, 10));
      }
    }
    if (offset !== verified.payload.length) throw Error("blob size mismatch");
    await publish(schema.worker.Events.Committed.source(context.world, schema.worker.TYPE_ID),
      new schema.values.Notice({ entity: verified.entity, content: verified.content, edition: verified.edition }));
    const updates = new Stream(1n);
    const task = (async () => {
      const sender = await context.streams.sender(updates);
      while (held && !context.signal.aborted) await new Promise(resolve => {
        const done = () => { waiters.delete(done); context.signal.removeEventListener("abort", done); resolve(); };
        waiters.add(done); context.signal.addEventListener("abort", done, { once: true });
      });
      for (let n = 0n; n < 20n; n++) { await sender.send(verified.edition * 100n + n); produced++; }
      await sender.close();
    })().catch(error => {
      if (!context.signal.aborted && !(error instanceof StreamError && context.streams.reason !== undefined)) failures.push(String(error));
    });
    tasks.add(task); void task.finally(() => tasks.delete(task));
    return new schema.values.Output({ asset: verified, updates });
  },
});
// Registration deliberately does not report readiness. The parent must request it explicitly.
process.send?.({ registered: true });
process.on("message", message => {
  void (async () => {
    switch (message.action) {
      case "ready":
        if ((await world.lifecycle()).state !== WorldState.Running) throw Error("ready requested outside Running");
        await ready(world); break;
      case "hold": held = true; break;
      case "release": held = false; for (const resolve of [...waiters]) resolve(); break;
      case "counts": await world.instances(); break; // Fence terminal scope notifications on the same socket.
      default: throw Error("unknown process control");
    }
    process.send?.({ id: message.id, result: { calls, produced, tasks: tasks.size, failures } });
  })().catch(error => { process.send?.({ id: message.id, error: String(error) }); });
});
process.on("disconnect", () => { client.close(); });
