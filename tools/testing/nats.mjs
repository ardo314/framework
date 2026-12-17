// Real-broker fixture through the runtime CLI; no runtime/SDK implementation imports.
import { execFileSync, spawn } from "node:child_process";
import { createServer } from "node:net";
import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";

async function port() {
  const listener = createServer();
  await new Promise((resolve, reject) => { listener.once("error", reject); listener.listen(0, "127.0.0.1", resolve); });
  const port = listener.address().port;
  await new Promise(resolve => listener.close(resolve));
  return port;
}
export async function configureNats(runtime, configPath) {
  const seed = path.join(path.dirname(configPath), "nats-seed.json");
  execFileSync(runtime, ["init-nats", "--config", seed], { stdio: ["ignore", "ignore", "pipe"] });
  const nats = JSON.parse(await readFile(seed, "utf8")).nats;
  nats.url = `nats://127.0.0.1:${await port()}`;
  nats.browser_url = `ws://127.0.0.1:${await port()}`;
  const config = JSON.parse(await readFile(configPath, "utf8")); config.nats = nats;
  await writeFile(configPath, JSON.stringify(config));
  const brokerConfig = path.join(path.dirname(configPath), "nats.conf");
  await writeFile(brokerConfig, execFileSync(runtime, ["nats-config", "--config", configPath]));
  const broker = spawn(process.env.NATS_SERVER_BIN ?? "nats-server", ["-c", brokerConfig], { stdio: "ignore" });
  await new Promise((resolve, reject) => {
    let finished = false;
    const timer = setTimeout(() => { finished = true; broker.kill(); reject(new Error("NATS fixture startup timeout")); }, 5000);
    broker.once("error", error => { finished = true; clearTimeout(timer); reject(error); });
    broker.once("exit", code => { if (!finished) { finished = true; clearTimeout(timer); reject(new Error(`NATS fixture exited ${code}`)); } });
    const probe = async () => {
      try {
        const { connect } = await import("node:net");
        const socket = connect({ host: "127.0.0.1", port: Number(new URL(nats.url).port) });
        socket.once("connect", () => { socket.destroy(); if (!finished) { finished = true; clearTimeout(timer); resolve(); } });
        socket.once("error", () => { socket.destroy(); if (!finished) setTimeout(probe, 10); });
      } catch (error) { finished = true; clearTimeout(timer); broker.kill(); reject(error); }
    };
    void probe();
  });
  return broker;
}
