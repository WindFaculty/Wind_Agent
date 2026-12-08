/**
 * Shared helpers for the M1 acceptance harness: isolated profile fixtures,
 * generated workspace repositories, event-log inspection, host RPC through the
 * page bridge and Windows process inspection.
 *
 * Used by `scripts/m1/measure.ts` and `scripts/m1/wb.ts`; see cdp.ts for the
 * driver usage notes.
 */

import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import type { DesktopSession } from "./cdp";
import { runPowerShell } from "./cdp";

export interface EventLine {
  v: number;
  seq: number;
  session_id: string;
  turn_id?: string;
  item_id?: string;
  type: string;
  ts: number;
  payload: Record<string, unknown>;
}

export interface WorkspaceSummary {
  workspace_id: string;
  name: string;
  root: string;
  storage_mode: string;
  is_open: boolean;
}

export interface ModelRef {
  provider_id: string;
  model_id: string;
}

export interface RpcFailure {
  ok: false;
  error: { code?: number; message?: string; data?: { code?: string } };
}

export type RpcResult<T> = { ok: true; value: T } | RpcFailure;

export function writeJson(path: string, value: unknown): void {
  mkdirSync(join(path, ".."), { recursive: true });
  writeFileSync(path, JSON.stringify(value, null, 2));
}

export function readJson<T>(path: string): T | null {
  try {
    return JSON.parse(readFileSync(path, "utf8")) as T;
  } catch {
    return null;
  }
}

export function profilePath(root: string, ...parts: string[]): string {
  return join(root, ...parts);
}

/** Writes `config/settings.json` with the given model as default/summary. */
export function writeProfileSettings(
  root: string,
  options: {
    defaultModel?: ModelRef;
    summaryModel?: ModelRef;
    maxSteps?: number;
    commandTimeoutS?: number;
  } = {},
): void {
  const settings: Record<string, unknown> = {
    max_steps: options.maxSteps ?? 50,
    command_timeout_s: options.commandTimeoutS ?? 120,
    external_agents: [],
    acp_agents: [],
  };
  if (options.defaultModel) settings.default_model = options.defaultModel;
  if (options.summaryModel ?? options.defaultModel) {
    settings.summary_model = options.summaryModel ?? options.defaultModel;
  }
  writeJson(profilePath(root, "config", "settings.json"), settings);
}

export interface WorkspaceSeed {
  root: string;
  name?: string;
  workspaceId?: string;
  lastOpened?: number;
}

/** Replaces `config/workspaces.json` with the given workspaces. */
export function seedWorkspaces(root: string, workspaces: WorkspaceSeed[]): void {
  const records = workspaces.map((workspace, index) => ({
    workspace_id: workspace.workspaceId ?? `m1seed${String(index).padStart(10, "0")}`,
    root: workspace.root,
    name: workspace.name ?? workspace.root.split(/[\\/]/).filter(Boolean).pop() ?? "workspace",
    storage_mode: "app_data",
    last_opened: workspace.lastOpened ?? Date.now() - index,
  }));
  writeJson(profilePath(root, "config", "workspaces.json"), records);
}

/** Adds the workspaces without dropping existing records. */
export function addSeededWorkspaces(root: string, workspaces: WorkspaceSeed[]): void {
  const path = profilePath(root, "config", "workspaces.json");
  const existing = readJson<Record<string, unknown>[]>(path) ?? [];
  const merged = [...existing];
  for (const [index, workspace] of workspaces.entries()) {
    const record = {
      workspace_id: workspace.workspaceId ?? `m1seed${String(index).padStart(10, "0")}`,
      root: workspace.root,
      name: workspace.name ?? workspace.root.split(/[\\/]/).filter(Boolean).pop() ?? "workspace",
      storage_mode: "app_data",
      last_opened: workspace.lastOpened ?? Date.now() - index,
    };
    const position = merged.findIndex((entry) => entry.root === record.root);
    if (position >= 0) merged[position] = record;
    else merged.push(record);
  }
  writeJson(path, merged);
}

export interface CatalogProvider {
  id: string;
  name: string;
  protocol: "openai_chat" | "openai_responses" | "anthropic_messages";
  base_url: string;
  auth: "bearer" | "x-api-key";
  include_usage?: boolean;
}

export interface CatalogModel {
  provider_id: string;
  model_id: string;
  display_name: string;
  context_window?: number;
  max_output_tokens?: number;
  supports_tools?: boolean;
  supports_reasoning?: boolean;
}

/** Writes `catalog/models.user.json` (the gateway's user catalogue). */
export function writeUserCatalog(
  root: string,
  providers: CatalogProvider[],
  models: CatalogModel[],
): void {
  writeJson(profilePath(root, "catalog", "models.user.json"), { providers, models });
}

/** Deletes the SQLite index (and WAL/SHM) so the next host start rebuilds it. */
export function deleteIndex(root: string): void {
  const index = profilePath(root, "index");
  rmSync(index, { recursive: true, force: true });
}

export function sleep(ms: number): Promise<void> {
  return Bun.sleep(ms);
}

/** Polls `probe` until it returns a truthy value or the timeout expires. */
export async function waitFor<T>(
  probe: () => T | Promise<T | undefined | null | false> | undefined | null | false,
  timeoutMs: number,
  description: string,
  intervalMs = 100,
): Promise<T> {
  const deadline = Date.now() + timeoutMs;
  let lastError: unknown;
  while (Date.now() < deadline) {
    try {
      const value = await probe();
      if (value) return value as T;
    } catch (error) {
      lastError = error;
    }
    await sleep(intervalMs);
  }
  const suffix = lastError instanceof Error ? ` (last error: ${lastError.message})` : "";
  throw new Error(`timed out after ${timeoutMs} ms waiting for ${description}${suffix}`);
}

/** Invokes an allowlisted host method through the page's Tauri bridge. */
export async function rpc<T = unknown>(
  app: DesktopSession,
  method: string,
  params: unknown = {},
): Promise<RpcResult<T>> {
  const call = JSON.stringify({ method, params });
  const expression = `(async () => {
    if (!window.__TAURI_INTERNALS__) {
      return { ok: false, error: { message: "__TAURI_INTERNALS__ missing" } };
    }
    try {
      const value = await window.__TAURI_INTERNALS__.invoke("rpc_call", ${call});
      return { ok: true, value };
    } catch (error) {
      return { ok: false, error };
    }
  })()`;
  return app.cdp.evaluate<RpcResult<T>>(expression, { timeoutMs: 180_000 });
}

/** Host RPC that throws on failure, for setup steps. */
export async function rpcOk<T = unknown>(
  app: DesktopSession,
  method: string,
  params: unknown = {},
): Promise<T> {
  const result = await rpc<T>(app, method, params);
  if (!result.ok) {
    throw new Error(`${method} failed: ${JSON.stringify(result.error)}`);
  }
  return result.value;
}

export async function listOpenWorkspaces(app: DesktopSession): Promise<WorkspaceSummary[]> {
  const result = await rpcOk<{ workspaces: WorkspaceSummary[] }>(app, "workspace/list");
  return result.workspaces.filter((workspace) => workspace.is_open);
}

/** Shows the given side view without toggling it closed when it is already active. */
export async function showSideView(
  app: DesktopSession,
  activity: "explorer" | "sessions" | "review" | "browser",
  selector: string,
): Promise<void> {
  if (await app.cdp.exists(selector)) return;
  await app.cdp.click(`[data-testid="activity-${activity}"]`);
  await app.cdp.waitForSelector(selector, 30_000);
}

/** Opens the seeded fixture from the start screen's recent list. */
export async function openRecentWorkspace(app: DesktopSession): Promise<void> {
  await app.cdp.waitForSelector('[data-testid="start-screen"]', 60_000);
  await app.cdp.waitForSelector('[data-testid="recent-open"]', 30_000);
  await app.cdp.click('[data-testid="recent-open"]');
  await app.cdp.waitForSelector('[data-testid="workspace-view"]', 60_000);
  await showSideView(app, "explorer", '[data-testid="file-tree"]');
}

/** Creates a session through the UI and returns its id. */
export async function createSession(app: DesktopSession): Promise<string> {
  const created = await app.cdp.evaluate<boolean>(`(() => {
    const button = document.querySelector('[data-testid="new-session"]');
    if (button instanceof HTMLButtonElement && !button.disabled) {
      button.click();
      return true;
    }
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "n", ctrlKey: true, bubbles: true }));
    return true;
  })()`);
  if (!created) throw new Error("could not start a new session");
  await app.cdp.waitForSelector('[data-testid="centre-tab-panel"]:not([hidden]) .composer textarea', 30_000);
  return waitFor(
    async () => {
      const id = await app.cdp.evaluate<string>(
        `document.querySelector('[data-testid="app-shell"]')?.getAttribute('data-active-session') ?? ""`,
      );
      return id || null;
    },
    30_000,
    "an active session",
  );
}

export async function sendPrompt(app: DesktopSession, text: string): Promise<void> {
  await app.cdp.waitForSelector('[data-testid="centre-tab-panel"]:not([hidden]) .composer textarea', 30_000);
  await app.cdp.fill('[data-testid="centre-tab-panel"]:not([hidden]) .composer textarea', text);
  const clicked = await app.cdp.evaluate<boolean>(`(() => {
    const button = document.querySelector('[data-testid="centre-tab-panel"]:not([hidden]) .composer button.primary');
    if (!(button instanceof HTMLButtonElement) || button.disabled) return false;
    button.click();
    return true;
  })()`);
  if (!clicked) throw new Error("composer send button is not available (turn running?)");
}

export async function clickCancel(app: DesktopSession): Promise<void> {
  const clicked = await app.cdp.evaluate<boolean>(`(() => {
    const button = document.querySelector('[data-testid="centre-tab-panel"]:not([hidden]) .composer button.danger');
    if (!(button instanceof HTMLButtonElement) || button.disabled) return false;
    button.click();
    return true;
  })()`);
  if (!clicked) throw new Error("composer cancel button is not available");
}

export async function lastAssistantText(app: DesktopSession): Promise<string> {
  return app.cdp.evaluate<string>(`(() => {
    const nodes = Array.from(document.querySelectorAll('[data-testid="centre-tab-panel"]:not([hidden]) .message-assistant'));
    return nodes.map((node) => node.textContent ?? "").join("\\n---\\n");
  })()`);
}

export async function waitAssistantText(
  app: DesktopSession,
  needle: string,
  timeoutMs: number,
): Promise<void> {
  await app.cdp.waitForExpression(
    `Array.from(document.querySelectorAll('[data-testid="centre-tab-panel"]:not([hidden]) .message-assistant')).some((node) => (node.textContent ?? "").includes(${JSON.stringify(needle)}))`,
    timeoutMs,
  );
}

// ---------------------------------------------------------------------------
// Session event logs
// ---------------------------------------------------------------------------

function walk(dir: string, out: string[]): void {
  let entries: import("node:fs").Dirent[];
  try {
    entries = readdirSync(dir, { withFileTypes: true });
  } catch {
    return;
  }
  for (const entry of entries) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) walk(path, out);
    else if (entry.isFile() && entry.name.endsWith(".jsonl")) out.push(path);
  }
}

export function sessionLogFiles(root: string): string[] {
  const files: string[] = [];
  walk(profilePath(root, "sessions"), files);
  return files;
}

export function readEventLines(path: string): EventLine[] {
  let raw: string;
  try {
    raw = readFileSync(path, "utf8");
  } catch {
    return [];
  }
  const lines: EventLine[] = [];
  for (const line of raw.split("\n")) {
    if (!line.trim()) continue;
    try {
      const value = JSON.parse(line) as EventLine & { type?: string };
      if (value.type === "sync") continue;
      if (typeof value.seq !== "number" || typeof value.session_id !== "string") continue;
      lines.push(value);
    } catch {
      // A torn tail from a crash is expected; later polls re-read the file.
    }
  }
  return lines;
}

export function sessionLogPath(root: string, sessionId: string): string | null {
  return (
    sessionLogFiles(root).find((path) => path.endsWith(`\\${sessionId}.jsonl`) || path.endsWith(`/${sessionId}.jsonl`)) ??
    null
  );
}

export function sessionEvents(root: string, sessionId: string): EventLine[] {
  const path = sessionLogPath(root, sessionId);
  return path ? readEventLines(path) : [];
}

export function latestSessionId(root: string): string | null {
  const files = sessionLogFiles(root)
    .map((path) => {
      try {
        return { path, mtime: statSync(path).mtimeMs };
      } catch {
        return null;
      }
    })
    .filter((entry): entry is { path: string; mtime: number } => entry !== null)
    .sort((left, right) => right.mtime - left.mtime);
  const newest = files[0]?.path;
  if (!newest) return null;
  const name = newest.split(/[\\/]/).pop() ?? "";
  return name.replace(/\.jsonl$/, "");
}

export async function waitForEvent(
  root: string,
  sessionId: string,
  predicate: (event: EventLine) => boolean,
  timeoutMs: number,
  description: string,
): Promise<EventLine> {
  return waitFor(
    () => sessionEvents(root, sessionId).find(predicate) ?? null,
    timeoutMs,
    description,
    100,
  );
}

export interface TurnOutcome {
  turnId: string;
  state: string;
  completed: EventLine;
}

/** Waits for the next turn (after `afterTurnId`) to complete. */
export async function waitForTurnCompleted(
  root: string,
  sessionId: string,
  turnId: string | null,
  // Reasoning models on free endpoints can take minutes per turn.
  timeoutMs = 600_000,
): Promise<TurnOutcome> {
  return waitFor(
    () => {
      const events = sessionEvents(root, sessionId);
      const starts = events.filter((event) => event.type === "turn_started");
      // The given turn, or the newest one when the caller does not know it.
      const start = turnId
        ? starts.find((event) => event.turn_id === turnId)
        : starts.at(-1);
      if (!start?.turn_id) return null;
      const completed = events.find(
        (event) =>
          event.type === "turn_completed" && event.turn_id === start.turn_id,
      );
      if (!completed) return null;
      return {
        turnId: start.turn_id,
        state: String(completed.payload.state ?? ""),
        completed,
      };
    },
    timeoutMs,
    "a completed turn",
  );
}

export function turnStartedAt(root: string, sessionId: string, turnId: string): EventLine | undefined {
  return sessionEvents(root, sessionId).find(
    (event) => event.type === "turn_started" && event.turn_id === turnId,
  );
}

// ---------------------------------------------------------------------------
// Windows processes
// ---------------------------------------------------------------------------

export interface ProcessRow {
  ProcessId: number;
  ParentProcessId: number;
  Name: string;
  CommandLine?: string;
}

let processCache: { at: number; rows: ProcessRow[] } | null = null;

export function processTable(): ProcessRow[] {
  if (processCache && Date.now() - processCache.at < 250) return processCache.rows;
  const raw = runPowerShell(
    `Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,CommandLine | ConvertTo-Json -Compress`,
    60_000,
  );
  let rows: ProcessRow[] = [];
  if (raw) {
    try {
      const parsed = JSON.parse(raw) as ProcessRow | ProcessRow[];
      rows = Array.isArray(parsed) ? parsed : [parsed];
    } catch {
      rows = [];
    }
  }
  processCache = { at: Date.now(), rows };
  return rows;
}

export function descendantsOf(pid: number): ProcessRow[] {
  const rows = processTable();
  const children = new Map<number, ProcessRow[]>();
  for (const row of rows) {
    const list = children.get(row.ParentProcessId) ?? [];
    list.push(row);
    children.set(row.ParentProcessId, list);
  }
  const result: ProcessRow[] = [];
  const queue = [pid];
  while (queue.length > 0) {
    const current = queue.shift() as number;
    for (const child of children.get(current) ?? []) {
      result.push(child);
      queue.push(child.ProcessId);
    }
  }
  return result;
}

export function processAliveFast(pid: number): boolean {
  return processTable().some((row) => row.ProcessId === pid);
}

export async function waitForProcessesGone(
  pids: number[],
  timeoutMs: number,
  description: string,
): Promise<void> {
  await waitFor(
    () => pids.every((pid) => !processAliveFast(pid)),
    timeoutMs,
    description,
    200,
  );
}

// ---------------------------------------------------------------------------
// Fixture repository
// ---------------------------------------------------------------------------

export interface FixtureRepo {
  root: string;
  marker: string;
  secret: string;
}

export function runProcess(
  command: string[],
  cwd: string,
  options: { allowFailure?: boolean } = {},
): { code: number; stdout: string; stderr: string } {
  const child = Bun.spawnSync(command, {
    cwd,
    stdout: "pipe",
    stderr: "pipe",
    env: { ...process.env },
  });
  const stdout = child.stdout.toString();
  const stderr = child.stderr.toString();
  if (child.exitCode !== 0 && !options.allowFailure) {
    throw new Error(`${command.join(" ")} failed (${child.exitCode}): ${stderr || stdout}`);
  }
  return { code: child.exitCode ?? -1, stdout, stderr };
}

function git(root: string, args: string[]): void {
  runProcess(
    [
      "git",
      "-c",
      "user.name=M1 Fixture",
      "-c",
      "user.email=m1-fixture@example.invalid",
      ...args,
    ],
    root,
  );
}

/**
 * Creates a fresh Node project with one planted bug in each of three files,
 * a failing `npm test`, a `.env` secret and a README marker.
 */
export function createFixtureRepo(root: string): FixtureRepo {
  rmSync(root, { recursive: true, force: true });
  mkdirSync(join(root, "src"), { recursive: true });
  const marker = `M1-README-${crypto.randomUUID().slice(0, 8).toUpperCase()}`;
  const secret = `wa-canary-${crypto.randomUUID()}`;

  writeFileSync(
    join(root, "package.json"),
    JSON.stringify(
      {
        name: "m1-fixture",
        private: true,
        scripts: { test: "node test.js" },
      },
      null,
      2,
    ),
  );
  writeFileSync(
    join(root, "README.md"),
    `# M1 fixture\n\nDistinctive marker: ${marker}\n\nThe test command is \`npm test\`.\n`,
  );
  writeFileSync(join(root, "obsolete.txt"), "delete me\n");
  writeFileSync(join(root, ".env"), `SECRET_TOKEN=${secret}\n`);
  writeFileSync(
    join(root, "src", "math.js"),
    [
      "// Intentionally broken for the M1 acceptance fixture.",
      "function add(a, b) {",
      "  return a - b;",
      "}",
      "",
      "function subtract(a, b) {",
      "  return a - b;",
      "}",
      "",
      "module.exports = { add, subtract };",
      "",
    ].join("\n"),
  );
  writeFileSync(
    join(root, "src", "format.js"),
    [
      "// Intentionally broken for the M1 acceptance fixture.",
      "function percentOf(part, total) {",
      "  return (total / part) * 100;",
      "}",
      "",
      "module.exports = { percentOf };",
      "",
    ].join("\n"),
  );
  writeFileSync(
    join(root, "src", "main.js"),
    [
      'const { subtract } = require("./math");',
      "",
      "// Intentionally broken for the M1 acceptance fixture.",
      "function summarize(a, b) {",
      "  return `${a} + ${b} = ${subtract(a, b)}`;",
      "}",
      "",
      "module.exports = { summarize };",
      "",
    ].join("\n"),
  );
  writeFileSync(
    join(root, "test.js"),
    [
      'const assert = require("node:assert");',
      'const { add } = require("./src/math");',
      'const { percentOf } = require("./src/format");',
      'const { summarize } = require("./src/main");',
      "",
      'assert.strictEqual(add(2, 3), 5, "add");',
      'assert.strictEqual(percentOf(25, 200), 12.5, "percentOf");',
      'assert.strictEqual(summarize(2, 3), "2 + 3 = 5", "summarize");',
      'console.log("fixture tests passed");',
      "",
    ].join("\n"),
  );

  git(root, ["init", "-b", "main"]);
  // A repo-local identity so the agent's own `git commit` works on machines
  // without a global git identity.
  git(root, ["config", "user.name", "M1 Fixture"]);
  git(root, ["config", "user.email", "m1-fixture@example.invalid"]);
  git(root, ["add", "-A"]);
  git(root, ["commit", "-m", "fixture baseline"]);

  return { root, marker, secret };
}

/** Current file text, or null when missing. */
export function fileText(path: string): string | null {
  try {
    return readFileSync(path, "utf8");
  } catch {
    return null;
  }
}

export function exists(path: string): boolean {
  return existsSync(path);
}
