import { watch } from "node:fs";
import { join } from "node:path";

export async function dev(root: string, desktop: string, bun: string, env: NodeJS.ProcessEnv) {
  const children = new Set<Bun.Subprocess>();
  const start = (args: string[], cwd = root) => {
    const process = Bun.spawn(args, { cwd, env, stdout: "inherit", stderr: "inherit" });
    children.add(process);
    void process.exited.finally(() => children.delete(process));
    return process;
  };
  const watchers: ReturnType<typeof watch>[] = [];
  let done = false;
  let failed = false;
  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => { resolveClosed = resolve; });
  function close() {
    if (done) return;
    done = true;
    for (const watcher of watchers) watcher.close();
    for (const child of children) child.kill();
    resolveClosed();
  }
  process.on("SIGINT", close);
  process.on("SIGTERM", close);

  let app: Bun.Subprocess | undefined;
  let dirty = true;
  let building = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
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
        const build = start(["cargo", "build", "--locked", "-p", "windagent-desktop", "-p", "windagent-runtime-host"]);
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
  function changed() {
    dirty = true;
    clearTimeout(timer);
    timer = setTimeout(() => void rebuild(), 200);
  }

  try {
    for (const directory of ["apps/desktop/src-tauri/src", "apps/desktop/src-tauri/capabilities", "crates/protocol/src", "crates/runtime-host/src"]) {
      watchers.push(watch(join(root, directory), { recursive: true }, changed));
    }
    for (const directory of [".", "apps/desktop/src-tauri", "crates/protocol", "crates/runtime-host"]) {
      watchers.push(watch(join(root, directory), (_event, file) => {
        if (file && /^(Cargo\.(toml|lock)|build\.rs|tauri(\.dev)?\.conf\.json)$/.test(file)) {
          // Config supplied by the launcher is read fresh on the next dev session.
          if (file === "tauri.dev.conf.json") console.log("Restart bun run dev to apply dev config changes.");
          else changed();
        }
      }));
    }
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
    clearTimeout(timer);
    process.off("SIGINT", close);
    process.off("SIGTERM", close);
  }
}
