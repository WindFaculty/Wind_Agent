/**
 * Chỉ kiểm và chạy test cho crate bị ảnh hưởng bởi thay đổi so với nhánh gốc.
 *
 *   bun scripts/affected.ts list|check|test [--base <ref>] [--direct]
 *
 * `--direct` chỉ lấy crate chứa tệp đã sửa, bỏ qua các crate phụ thuộc vào chúng.
 */
import { join } from "node:path";
import { dependents } from "./arch/graph";
import type { Crate } from "./arch/rules";
import { loadCrates, output, root } from "./arch/workspace";
import { packageArgs, PROGRAMS } from "./programs";

/** Đổi các tệp này có thể ảnh hưởng mọi crate. */
const GLOBAL = /^(Cargo\.(toml|lock)|rust-toolchain\.toml|clippy\.toml|rustfmt\.toml|\.cargo\/.*|\.config\/nextest\.toml)$/;
/** Test đọc dữ liệu nằm ngoài thư mục crate. */
const OUTSIDE: [RegExp, string][] = [[/^tools\/safety-eval\//, "windagent-runtime-host"]];

/** Tệp khác nhánh gốc, gồm cả phần chưa commit và tệp mới. */
export async function changedFiles(base = "origin/main", cwd = root): Promise<string[]> {
  const start = (await output(["git", "merge-base", base, "HEAD"], cwd)).trim();
  const lists = await Promise.all([
    output(["git", "-c", "core.quotepath=off", "diff", "--name-only", "--no-renames", start], cwd),
    output(["git", "-c", "core.quotepath=off", "ls-files", "--others", "--exclude-standard"], cwd),
  ]);
  return [...new Set(lists.join("\n").split(/\r?\n/).filter(Boolean))].sort();
}

export function affectedCrates(files: string[], crates: Crate[], direct = false): string[] {
  if (files.some((file) => GLOBAL.test(file))) return crates.map((crate) => crate.name).sort();
  const longest = [...crates].sort((a, b) => b.path.length - a.path.length);
  const changed = new Set<string>();
  for (const file of files) {
    const owner = longest.find((crate) => file.startsWith(`${crate.path}/`))?.name;
    if (owner) changed.add(owner);
    for (const [pattern, name] of OUTSIDE) if (pattern.test(file)) changed.add(name);
  }
  if (direct) return [...changed].sort();
  return [...dependents(new Map(crates.map((crate) => [crate.name, new Set(crate.internal)])), changed)].sort();
}

async function run(command: string[], cwd = root) {
  console.log(`> ${command.map((part) => (part === process.execPath ? "bun" : part)).join(" ")}`);
  const child = Bun.spawn(command, { cwd, stdin: "inherit", stdout: "inherit", stderr: "inherit" });
  if ((await child.exited) !== 0) throw new Error(`Thất bại: ${command.slice(0, 2).join(" ")}`);
}

async function main() {
  const [action = "list", ...options] = Bun.argv.slice(2);
  const at = options.indexOf("--base");
  const files = await changedFiles(at >= 0 ? options[at + 1] : undefined);
  const names = affectedCrates(files, await loadCrates(), options.includes("--direct"));
  const packages = names.flatMap((name) => ["-p", name]);
  const bun = process.execPath;
  const desktop = join(root, "apps", "desktop");
const apiClient = join(root, "packages", "api-client");
  const frontend = files.some((file) => file.startsWith("apps/desktop/") && !file.startsWith("apps/desktop/src-tauri/"));
  const client = files.some((file) => file.startsWith("packages/api-client/")) || names.includes("windagent-api-v4");
  const scripts = files.some((file) => /^(scripts|tests)\/.*\.ts$|^arch/.test(file));
  // Crate desktop nhúng bản dựng giao diện nên cần có `dist` trước khi biên dịch.
  const needsDist = names.includes("windagent-desktop") && !(await Bun.file(join(desktop, "dist", "index.html")).exists());

  console.log(`${files.length} tệp thay đổi, ${names.length} crate bị ảnh hưởng: ${names.join(", ") || "không có"}`);
  switch (action) {
    case "list":
      return;
    case "check":
      await run([bun, "scripts/check-arch.ts"]);
      if (scripts) await run([bun, "x", "--no-install", "oxlint", "--deny-warnings", "scripts", "tests"]);
      if (frontend) await run([bun, "run", "check"], desktop);
      if (client) {
        await run([bun, "run", "typecheck"], apiClient);
        await run([bun, "x", "--no-install", "oxlint", "--deny-warnings", "packages/api-client/src", "packages/api-client/test", "packages/api-client/example"]);
      }
      if (names.length === 0) return;
      if (names.includes("windagent-api-v4")) await run([bun, "scripts/check-protocol-drift.ts"]);
      if (needsDist) await run([bun, "run", "build"], desktop);
      await run(["cargo", "fmt", "--all", "--", "--check"]);
      await run(["cargo", "clippy", "--locked", "--all-targets", ...packages, "--", "-D", "warnings"]);
      return;
    case "test":
      if (scripts) await run([bun, "test", "./tests"]);
      if (frontend) await run([bun, "test", "apps/desktop/src", "apps/desktop/scripts"]);
      if (client) await run([bun, "test", "./packages/api-client"]);
      if (needsDist) await run([bun, "run", "build"], desktop);
      // The host starts its services from the programs beside it; cargo test does not build them.
      if (names.includes("windagent-runtime-host")) await run(["cargo", "build", "--locked", ...packageArgs(PROGRAMS)]);
      if (names.length > 0) await run(["cargo", "test", "--locked", ...packages]);
      return;
    default:
      throw new Error("Dùng: list, check hoặc test.");
  }
}

if (import.meta.main)
  main().catch((error) => {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  });
