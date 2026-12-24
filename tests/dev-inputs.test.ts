import { afterEach, beforeEach, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { watchDevInputs } from "../scripts/dev-inputs";

const source = join("crates/runtime-host/src", "rpc", "session.rs");
let root: string;
let changes: string[];
let close: () => void;

beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), "wind-dev-watch-"));
  for (const dir of ["apps/desktop/src-tauri/src", "apps/desktop/src-tauri/capabilities", "crates/runtime-host/src/rpc", "crates/runtime-host/tests"]) {
    mkdirSync(join(root, dir), { recursive: true });
  }
  writeFileSync(join(root, source), "fn a() {}");
  writeFileSync(join(root, "Cargo.lock"), "v1");
  changes = [];
  close = watchDevInputs(root, (path) => changes.push(path));
});

afterEach(() => {
  close();
  rmSync(root, { recursive: true, force: true });
});

async function waitForChanges(count: number) {
  const end = Date.now() + 2_000;
  while (changes.length < count && Date.now() < end) await Bun.sleep(25);
  expect(changes).toHaveLength(count);
}

test("chat reads, access time updates and identical saves keep the Dev process alive", async () => {
  for (const file of [source, "Cargo.lock"]) {
    const path = join(root, file);
    utimesSync(path, new Date(Date.now() - 86_400_000), statSync(path).mtime);
    readFileSync(path);
  }
  await Bun.sleep(450);
  expect(changes).toEqual([]);
  writeFileSync(join(root, source), "fn a() {}");
  writeFileSync(join(root, "Cargo.lock"), "v1");
  await Bun.sleep(450);
  expect(changes).toEqual([]);
});

test("same-size Rust edits and atomic manifest replacements each trigger one rebuild", async () => {
  writeFileSync(join(root, source), "fn b() {}");
  writeFileSync(join(root, source), "fn c() {}");
  await waitForChanges(1);
  writeFileSync(join(root, "temp"), "v2");
  renameSync(join(root, "temp"), join(root, "Cargo.lock"));
  await waitForChanges(2);
  expect(changes).toEqual([source, "Cargo.lock"]);
});

test("adding and deleting a capability rebuilds even when other files are only read", async () => {
  const file = join("apps/desktop/src-tauri/capabilities", "new.json");
  writeFileSync(join(root, file), "{}");
  readFileSync(join(root, source));
  await waitForChanges(1);
  rmSync(join(root, file));
  await waitForChanges(2);
  expect(changes).toEqual([file, file]);
});

test("dev config and unrelated files do not automatically relaunch Desktop", async () => {
  writeFileSync(join(root, "apps/desktop/src-tauri/tauri.dev.conf.json"), "{}");
  writeFileSync(join(root, "note.txt"), "draft");
  writeFileSync(join(root, "crates/runtime-host/tests/chat.rs"), "fn t() {}");
  await Bun.sleep(450);
  expect(changes).toEqual([]);
});
