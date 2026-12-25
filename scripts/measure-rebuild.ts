#!/usr/bin/env bun
/**
 * bun scripts/measure-rebuild.ts [domain-or-crate ...]
 * Which crates an edit in a domain rebuilds, and how long until its tests can run.
 * With no selector, measures the core crate of every domain in the workspace.
 * Writes target/measure-rebuild/measure.{md,json} using the worktree's default Cargo target.
 */
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { root, loadCrates, output } from "./arch/workspace";
import { stripRust } from "./arch/rust-source";

const host = ["build", "-p", "windagent-runtime-host"];
const maxMs = 10_000;
const env: NodeJS.ProcessEnv = {
  ...process.env,
  CARGO_BUILD_JOBS: "8",
  CARGO_NET_OFFLINE: "true",
  CARGO_TERM_PROGRESS_WHEN: "never",
};
delete env.CARGO_TARGET_DIR;
delete process.env.CARGO_TARGET_DIR;
process.env.CARGO_NET_OFFLINE = "true";

type Artifact = { reason: "compiler-artifact"; package_id: string; fresh: boolean };
type Diagnostic = { reason: "compiler-message"; message: { level: string; rendered: string | null } };
type Build = { exitCode: number; freshFalse: string[]; diagnostics: string };
type Timing = Build & { ms: number };
type Core = { name: string; path: string };
type Measurement = {
  crate: string;
  source?: string;
  host?: Build;
  otherCores: string[];
  isolationPass: boolean | null;
  samples: Timing[];
  medianMs: number | null;
  timePass: boolean | null;
  errors: string[];
};

const controller = new AbortController();
for (const signal of ["SIGINT", "SIGTERM"] as const) {
  process.once(signal, () => controller.abort(new Error(signal)));
}

function packageName(id: string): string {
  // Cargo package IDs omit the name after # when it equals the last URL segment.
  const split = id.lastIndexOf("#");
  const source = id.slice(0, split);
  const fragment = id.slice(split + 1);
  return fragment.includes("@")
    ? fragment.slice(0, fragment.lastIndexOf("@"))
    : decodeURIComponent(source.slice(source.lastIndexOf("/") + 1));
}

async function build(args: string[], saved?: number): Promise<Timing> {
  controller.signal.throwIfAborted();
  const child = Bun.spawn(["cargo", ...args, "--message-format=json", "--locked"], {
    cwd: root,
    env,
    stdin: "ignore",
    stdout: "pipe",
    stderr: "pipe",
    signal: controller.signal,
  });
  const [stdout, stderr, completion] = await Promise.all([
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
    child.exited.then((exitCode) => ({ exitCode, ms: saved === undefined ? 0 : performance.now() - saved })),
  ]);
  const { exitCode, ms } = completion;
  const freshFalse = new Set<string>();
  const diagnostics: string[] = [];
  for (const line of stdout.split("\n")) {
    if (!line.startsWith("{")) continue;
    const message = JSON.parse(line) as Artifact | Diagnostic;
    if (message.reason === "compiler-artifact" && message.fresh === false) {
      freshFalse.add(packageName(message.package_id));
    }
    if (message.reason === "compiler-message" && message.message.level === "error") {
      if (message.message.rendered) diagnostics.push(message.message.rendered);
    }
  }
  return {
    exitCode,
    ms,
    freshFalse: [...freshFalse].sort(),
    diagnostics: exitCode === 0 ? "" : [...diagnostics, stderr.trim()].join("\n").trim(),
  };
}

async function warm(args: string[]): Promise<void> {
  const result = await build(args);
  if (result.exitCode !== 0) {
    throw new Error(`Warm-up cargo ${args.join(" ")}: exit ${result.exitCode}\n${result.diagnostics}`);
  }
}

function mutation(core: Core) {
  const src = join(root, core.path, "src");
  const files = [...new Bun.Glob("**/*.rs").scanSync({ cwd: src })]
    .map((path) => path.replaceAll("\\", "/"))
    .filter((path) => !/(^|\/)(tests?|bin)(\/|\.rs$)/.test(path))
    .sort();
  for (const file of files) {
    const path = join(src, file);
    const original = readFileSync(path);
    const text = original.toString("utf8");
    const signature = /^(?<indent>[ \t]*)(?:pub(?:\([^)]*\))? )?(?:(?:async|const|unsafe) )*fn \w+\([^\r\n]*\)(?: -> [^\r\n{;]+)? \{(?<eol>\r?\n)/m;
    const match = signature.exec(stripRust(text).split(/#\[cfg\(test\)\]/, 1)[0]!);
    if (!match || !match.groups) continue;
    const offset = Buffer.byteLength(text.slice(0, match.index + match[0].length));
    const line = Buffer.from(`${match.groups.indent}    // BE9 rebuild probe${match.groups.eol}`);
    const modified = Buffer.concat([original.subarray(0, offset), line, original.subarray(offset)]);
    return { path, original, modified };
  }
  throw new Error(`No function body found in ${core.path}/src`);
}

async function afterEdit(edit: ReturnType<typeof mutation>, args: string[]): Promise<Timing> {
  controller.signal.throwIfAborted();
  if (!readFileSync(edit.path).equals(edit.original)) {
    throw new Error(`Source changed since discovery: ${edit.path}`);
  }
  try {
    writeFileSync(edit.path, edit.modified);
    const saved = performance.now();
    return await build(args, saved);
  } finally {
    restore(edit);
  }
}

function restore(edit: ReturnType<typeof mutation>) {
  writeFileSync(edit.path, edit.original);
  if (!readFileSync(edit.path).equals(edit.original)) {
    throw new Error(`Restore verification failed: ${edit.path}`);
  }
}

async function measure(core: Core, allCores: Set<string>, result: Measurement) {
  const edit = mutation(core);
  result.source = relative(root, edit.path).replaceAll("\\", "/");

  try {
    console.error(`[${core.name}] host warm-up + isolation`);
    await warm(host);
    const { ms: _ms, ...rebuilt } = await afterEdit(edit, host);
    result.host = rebuilt;
    result.otherCores = rebuilt.freshFalse.filter((name) => name !== core.name && allCores.has(name));
    if (rebuilt.exitCode !== 0 || !rebuilt.freshFalse.includes(core.name)) {
      throw new Error(`Invalid isolation sample: exit ${rebuilt.exitCode}, edited crate fresh=false: ${rebuilt.freshFalse.includes(core.name)}`);
    }
    result.isolationPass = result.otherCores.length === 0;
  } catch (error) {
    result.errors.push(String(error));
  }

  try {
    console.error(`[${core.name}] test warm-up + 3 timings`);
    const test = ["test", "-p", core.name, "--no-run"];
    await warm(test);
    for (let repeat = 0; repeat < 3; repeat++) {
      result.samples.push(await afterEdit(edit, test));
    }
    if (result.samples.some((sample) => sample.exitCode !== 0 || !sample.freshFalse.includes(core.name))) {
      throw new Error("Invalid test sample: cargo failed or the edited crate was not rebuilt");
    }
    result.medianMs = result.samples.map(({ ms }) => ms).sort((a, b) => a - b)[1]!;
    result.timePass = result.medianMs <= maxMs;
  } catch (error) {
    result.errors.push(String(error));
  }
}

function markdown(results: Measurement[]) {
  const outcome = (pass: boolean | null) => pass === null ? "Chưa xác nhận" : pass ? "Đạt" : "Không đạt";
  const seconds = (ms: number) => (ms / 1_000).toFixed(3);
  const rows = results.map((row) =>
    `| \`${row.crate}\` | ${row.source ? `\`${row.source}\`` : "—"} | ${row.host?.freshFalse.join(", ") || "—"} | ${row.otherCores.join(", ") || "—"} | ${outcome(row.isolationPass)} | ${row.samples.map(({ ms }) => seconds(ms)).join(", ") || "—"} | ${row.medianMs === null ? "—" : seconds(row.medianMs)} | ${outcome(row.timePass)} |`,
  );
  const errors = results.flatMap((row) => row.errors.map((error) => `- \`${row.crate}\` — ${error.replaceAll(/\r?\n/g, " ")}`));
  return [
    "# BE9 · Đo cô lập build",
    "",
    "| Crate | Tệp sửa tạm | Crate fresh=false | Core khác | Cô lập | Ba lần (s) | Trung vị (s) | ≤ 10 s |",
    "| --- | --- | --- | --- | --- | --- | --- | --- |",
    ...rows,
    ...(errors.length ? ["", "## Lỗi phép đo", "", ...errors] : []),
    "",
  ].join("\n");
}

const cores = (await loadCrates())
  .filter(({ path }) => /^crates\/domains\/[^/]+\/core$/.test(path))
  .sort((a, b) => a.path.localeCompare(b.path));
const allCores = new Set(cores.map(({ name }) => name));
const selectors = Bun.argv.slice(2);
const selected = new Set<Core>();
for (const selector of selectors) {
  const core = cores.find(({ name, path }) => selector === name || selector === dirname(path).split("/").at(-1));
  if (!core) throw new Error(`Unknown core selector: ${selector}`);
  selected.add(core);
}
const results: Measurement[] = [];
for (const core of (selectors.length ? selected : cores)) {
  if (controller.signal.aborted) break;
  const row: Measurement = {
    crate: core.name,
    otherCores: [],
    isolationPass: null,
    samples: [],
    medianMs: null,
    timePass: null,
    errors: [],
  };
  results.push(row);
  try {
    await measure(core, allCores, row);
  } catch (error) {
    row.errors.push(String(error));
  }
}

const dir = resolve(root, "target/measure-rebuild");
mkdirSync(dir, { recursive: true });
const report = markdown(results);
writeFileSync(join(dir, "measure.md"), report);
writeFileSync(join(dir, "measure.json"), JSON.stringify({
  timestamp: new Date().toISOString(),
  revision: (await output(["git", "rev-parse", "HEAD"])).trim(),
  settings: {
    jobs: env.CARGO_BUILD_JOBS,
    incremental: env.CARGO_INCREMENTAL ?? null,
    profileDevDebug: env.CARGO_PROFILE_DEV_DEBUG ?? null,
    limitMs: maxMs,
  },
  totalCoreCount: cores.length,
  interrupted: controller.signal.aborted,
  results,
}, null, 2) + "\n");
console.log(report);
process.exitCode = controller.signal.aborted || results.some((row) => row.errors.length) ? 2
  : results.some((row) => !row.isolationPass || !row.timePass) ? 1 : 0;
