declare module "node:process" {
  const process: {
    readonly versions: Readonly<{ node: string }>;
    readonly env: Readonly<Record<string, string | undefined>>;
    once(event: "SIGINT" | "SIGTERM", listener: () => void): void;
    removeListener(event: "SIGINT" | "SIGTERM", listener: () => void): void;
  };
  export default process;
}

declare module "node:fs/promises" {
  export function readFile(path: string, encoding: "utf8"): Promise<string>;
}
