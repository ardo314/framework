// Starts only the test's own child processes and force-kills them to model owner loss.
import { fork } from "node:child_process";
import path from "node:path";
export function processOwner(directory, url, token, handle) {
  let child, closed, sequence = 0, errors = ""; const pending = new Map();
  const kill = async () => {
    if (!child) return;
    const current = child, completed = closed; child = undefined;
    if (current.exitCode === null && current.signalCode === null) current.kill("SIGKILL");
    let timer;
    try { await Promise.race([completed, new Promise((_, reject) => {
      timer = setTimeout(() => reject(Error("plugin process did not close")), 5000);
    })]); } finally { clearTimeout(timer); }
    if (errors) throw Error(`independent plugin stderr: ${errors}`);
  };
  return {
    async control(action) {
      if (action === "kill") { await kill(); return { killed: true }; }
      if (action === "spawn") {
        await kill(); errors = "";
        const current = child = fork(path.join(directory, "plugin-process.mjs"), [url, token, String(handle)], {
          cwd: directory, windowsHide: true, execArgv: ["--unhandled-rejections=strict"], stdio: ["ignore", "pipe", "pipe", "ipc"],
        });
        closed = new Promise(resolve => current.once("close", resolve));
        current.stderr.on("data", data => { errors = (errors + data).slice(-32768); });
        current.stdout.resume();
        const registered = new Promise((resolve, reject) => {
          const timer = setTimeout(() => reject(Error(`plugin registration timed out: ${errors}`)), 15000);
          current.on("message", message => {
            if (message.registered) { clearTimeout(timer); resolve({ registered: true }); return; }
            const entry = pending.get(message.id); if (!entry) return; pending.delete(message.id); clearTimeout(entry.timer);
            if (message.error) entry.reject(Error(message.error)); else entry.resolve(message.result);
          });
          current.once("error", error => { clearTimeout(timer); reject(error); });
          current.once("exit", () => {
            clearTimeout(timer); reject(Error(`plugin process exited: ${errors}`));
            for (const entry of pending.values()) { clearTimeout(entry.timer); entry.reject(Error("plugin exited during control")); } pending.clear();
          });
        });
        return await registered;
      }
      if (!child?.connected) throw Error("plugin process is not connected");
      const id = ++sequence;
      return await new Promise((resolve, reject) => {
        const timer = setTimeout(() => { pending.delete(id); reject(Error("plugin control timed out")); }, 15000);
        pending.set(id, { resolve, reject, timer }); child.send({ id, action });
      });
    },
    close: kill,
  };
}
