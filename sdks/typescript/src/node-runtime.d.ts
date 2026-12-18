declare module "node:process" {
  const process: {
    readonly versions: Readonly<{ node: string }>;
    readonly env: Readonly<Record<string, string | undefined>>;
    once(event: "SIGINT" | "SIGTERM", listener: () => void): void;
    removeListener(event: "SIGINT" | "SIGTERM", listener: () => void): void;
  };
  export default process;
}
