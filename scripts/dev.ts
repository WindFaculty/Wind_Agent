import { join } from "node:path";
import { watchDevInputs } from "./dev-inputs";
import { packageArgs, PROGRAMS } from "./programs";

export async function dev(root: string, desktop: string, bun: string, env: NodeJS.ProcessEnv) {
  const children = new Set<Bun.Subprocess>();
  const start = (args: string[], cwd = root) => {
    const process = Bun.spawn(args, { cwd, env, stdout: "inherit", stderr: "inherit" });
    children.add(process);
    void process.exited.finally(() => children.delete(process));
    return process;
  };
  let stopWatching: (() => void) | undefined;
  let done = false;
  let failed = false;
  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => { resolveClosed = resolve; });
  function close() {
    if (done) return;
    done = true;
    stopWatching?.();
    for (const child of children) child.kill();
    resolveClosed();
  }
  process.on("SIGINT", close);
  process.on("SIGTERM", close);

  let app: Bun.Subprocess | undefined;
  let dirty = true;
  let building = false;
  async function rebuild() {
    if (building || done) return;
    building = true;
    try {
      while (dirty && !done) {
        dirty = false;
        const previous = app;
        app = undefined;
        if (previous) {
          previous.kill();
          await previous.exited;
        }
        const build = start(["cargo", "build", "--locked", ...packageArgs(["windagent-desktop", ...PROGRAMS])]);
        if (await build.exited !== 0) {
          if (!done) console.error("Rust build failed. Save a fix to retry, or press Ctrl+C.");
          continue;
        }
        if (dirty || done) continue;
        const launched = start([join(root, "target", "debug", "windagent-desktop.exe")]);
        app = launched;
        void launched.exited.then((code) => {
          if (!done && app === launched) {
            failed = code !== 0;
            close();
          }
        });
      }
    } catch (error) {
      console.error(error);
      failed = true;
      close();
    } finally {
      building = false;
    }
  }
  try {
    stopWatching = watchDevInputs(root, (path) => {
      console.log(`[dev] Rebuilding after change to ${path}`);
      dirty = true;
      void rebuild();
    });
    const vite = start([bun, "--bun", "vite"], desktop);
    void vite.exited.then((code) => {
      if (!done) {
        failed = true;
        console.error(`Vite exited with code ${code}.`);
        close();
      }
    });
    const startup = Date.now() + 10_000;
    while (!done) {
      const response = await fetch("http://127.0.0.1:1420/@vite/client", { signal: AbortSignal.timeout(500) }).catch(() => null);
      if (response?.ok && response.headers.get("content-type")?.includes("javascript")) break;
      if (Date.now() > startup) throw new Error("Vite did not become ready on 127.0.0.1:1420.");
      await Bun.sleep(100);
    }
    await rebuild();
    await closed;
    if (failed) throw new Error("Dev session ended with an error.");
  } finally {
    close();
    process.off("SIGINT", close);
    process.off("SIGTERM", close);
  }
}
