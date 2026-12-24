import { createHash } from "node:crypto";
import { readdirSync, readFileSync, watch } from "node:fs";
import { join } from "node:path";

const trees = [
  "apps/desktop/src-tauri/src",
  "apps/desktop/src-tauri/capabilities",
  "crates",
];
const parents = [".", "apps/desktop/src-tauri"];
// The Desktop does not contain them.
const skipped = new Set(["tests", "examples", "benches"]);
const manifest = /^(Cargo\.(toml|lock)|build\.rs|tauri(\.dev)?\.conf\.json)$/;
const devConfig = join("apps/desktop/src-tauri", "tauri.dev.conf.json");

// On Windows even reading a cold file during a turn can emit fs.watch("change")
// when NTFS updates its last-access time. Compare bytes and paths after the burst.
function snapshot(root: string) {
  const files = new Map<string, string>();
  function scan(directory: string, recursive: boolean) {
    for (const entry of readdirSync(join(root, directory), { withFileTypes: true })) {
      const path = join(directory, entry.name);
      if (recursive && entry.isDirectory()) {
        if (!skipped.has(entry.name)) scan(path, true);
      } else if (entry.isFile() && (recursive || manifest.test(entry.name))) {
        files.set(path, createHash("sha256").update(readFileSync(join(root, path))).digest("hex"));
      }
    }
  }
  for (const directory of trees) scan(directory, true);
  for (const directory of parents) scan(directory, false);
  return files;
}

export function watchDevInputs(root: string, onChange: (path: string) => void) {
  const watchers: ReturnType<typeof watch>[] = [];
  let previous = snapshot(root);
  let timer: ReturnType<typeof setTimeout> | undefined;
  function check(retry = true) {
    let current: ReturnType<typeof snapshot>;
    try {
      current = snapshot(root);
    } catch (error) {
      // An editor can briefly lock a file or move it during an atomic save.
      if (retry) timer = setTimeout(() => check(false), 200);
      else console.warn("Could not check Rust inputs. Save again to retry.", error);
      return;
    }
    if (previous.get(devConfig) !== current.get(devConfig)) {
      console.log("Restart bun run dev to apply dev config changes.");
    }
    const changed = [...new Set([...previous.keys(), ...current.keys()])].find(
      (path) => path !== devConfig && previous.get(path) !== current.get(path),
    );
    previous = current;
    if (changed) onChange(changed);
  }
  function schedule() {
    clearTimeout(timer);
    timer = setTimeout(check, 200);
  }
  function close() {
    for (const watcher of watchers) watcher.close();
    clearTimeout(timer);
  }
  try {
    for (const directory of trees) {
      watchers.push(watch(join(root, directory), { recursive: true }, schedule));
    }
    for (const directory of parents) {
      watchers.push(watch(join(root, directory), (_event, file) => {
        if (!file || manifest.test(file)) schedule();
      }));
    }
    return close;
  } catch (error) {
    close();
    throw error;
  }
}
