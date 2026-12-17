/**
 * M1 acceptance scenario runner (WB-01..WB-10) against the real dev desktop
 * app with the WebView2 CDP driver.
 *
 * Usage:
 *   bun scripts/m1/wb.ts [WB-01 WB-10 | all] --out-dir <dir> \
 *     [--model-a provider/model] [--model-b provider/model] \
 *     [--dry-run] [--profile <dir>] [--skip-canary]
 *
 * `--dry-run` launches the app, creates a fresh fixture repository and opens
 * it for every scenario that needs real models, then stops before sending any
 * prompt. WB-01 (no model) and the editor-save half of WB-10 still run.
 *
 * Every scenario writes `<out-dir>/<WB-id>.json`:
 *   { id, status: pass|fail|skipped|manual, steps: [{name, ok, detail}],
 *     started, duration_ms } plus screenshots under `<out-dir>/screenshots/`.
 * WB-08 needs the Codex CLI on PATH (its own login); it is skipped when absent.
 *
 * The secret canary runs after the scenarios and writes
 * `<out-dir>/canary.json`; it prints occurrence counts only, never key values.
 */

import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import {
  launch,
  repoRoot,
  stopViteServer,
  type DesktopSession,
} from "./cdp";
import {
  createFixtureRepo,
  createSession,
  descendantsOf,
  exists,
  fileText,
  lastAssistantText,
  openRecentWorkspace,
  runProcess,
  rpc,
  rpcOk,
  seedWorkspaces,
  sendPrompt,
  sessionEvents,
  showSideView,
  sleep,
  waitAssistantText,
  waitFor,
  waitForEvent,
  waitForProcessesGone,
  waitForTurnCompleted,
  writeProfileSettings,
  writeUserCatalog,
  type EventLine,
  type FixtureRepo,
  type ModelRef,
} from "./support";

type ScenarioStatus = "pass" | "fail" | "skipped" | "manual";

interface Step {
  name: string;
  ok: boolean;
  status?: ScenarioStatus;
  detail?: string;
}

interface Report {
  id: string;
  status: ScenarioStatus;
  steps: Step[];
  started: string;
  duration_ms: number;
  dry_run: boolean;
  profile_root: string;
  fixture: string | null;
  screenshots: string[];
  facts: Record<string, unknown>;
}

class Steps {
  readonly list: Step[] = [];
  /** Called with the step name when a step fails (the runner takes a screenshot). */
  onFail: ((name: string) => Promise<void>) | null = null;

  async run(name: string, fn: () => Promise<unknown>): Promise<boolean> {
    try {
      const detail = await fn();
      this.list.push({
        name,
        ok: true,
        detail: detail === undefined || detail === null ? undefined : String(detail),
      });
      return true;
    } catch (error) {
      this.list.push({
        name,
        ok: false,
        status: "fail",
        detail: error instanceof Error ? (error.stack ?? error.message) : String(error),
      });
      await this.onFail?.(name).catch(() => undefined);
      return false;
    }
  }

  skip(name: string, reason: string): void {
    this.list.push({ name, ok: false, status: "skipped", detail: reason });
  }

  manual(name: string, instructions: string): void {
    this.list.push({ name, ok: false, status: "manual", detail: instructions });
  }

  hasFailure(): boolean {
    return this.list.some((step) => step.status === "fail");
  }

  hasManual(): boolean {
    return this.list.some((step) => step.status === "manual");
  }

  hasSkipped(): boolean {
    return this.list.some((step) => step.status === "skipped");
  }

  hasPassed(): boolean {
    return this.list.some((step) => step.ok);
  }

  status(dryRun: boolean): ScenarioStatus {
    if (this.hasFailure()) return "fail";
    if (this.hasManual()) return "manual";
    if (this.list.length === 0) return "skipped";
    if (this.hasSkipped() && (dryRun || !this.hasPassed())) return "skipped";
    return "pass";
  }
}

interface RunConfig {
  outDir: string;
  profileRoot: string;
  screenshotsDir: string;
  trafficDir: string;
  dryRun: boolean;
  modelA: ModelRef;
  modelB: ModelRef;
}

interface ScenarioContext extends RunConfig {
  id: string;
  fixture: FixtureRepo;
  steps: Steps;
  app: DesktopSession | null;
  screenshots: string[];
  facts: Record<string, unknown>;
}

function parseModelRef(value: string): ModelRef {
  const slash = value.indexOf("/");
  if (slash <= 0 || slash === value.length - 1) {
    throw new Error(`model must be provider/model, got: ${value}`);
  }
  return {
    provider_id: value.slice(0, slash),
    model_id: value.slice(slash + 1),
  };
}

function modelKey(model: ModelRef): string {
  return `${model.provider_id}|${model.model_id}`;
}

async function screenshot(ctx: ScenarioContext, name: string): Promise<void> {
  if (!ctx.app) return;
  const path = join(ctx.screenshotsDir, `${ctx.id}-${name}.png`);
  await ctx.app.cdp.screenshot(path);
  ctx.screenshots.push(path);
}

async function startApp(
  ctx: ScenarioContext,
  options: { reseed?: boolean; settings?: boolean } = {},
): Promise<void> {
  if (options.reseed !== false) {
    seedWorkspaces(ctx.profileRoot, [{ root: ctx.fixture.root, name: "fixture" }]);
  }
  if (options.settings !== false) {
    writeProfileSettings(ctx.profileRoot, { defaultModel: ctx.modelA });
  }
  const trafficPath = join(ctx.trafficDir, `${ctx.id}.jsonl`);
  ctx.app = await launch({
    mode: "dev",
    profileRoot: ctx.profileRoot,
    trafficPath,
  });
  await openRecentWorkspace(ctx.app);
  await screenshot(ctx, "workspace");
}

async function stopApp(ctx: ScenarioContext): Promise<void> {
  if (ctx.app) {
    await ctx.app.close();
    ctx.app = null;
  }
}

function requireApp(ctx: ScenarioContext): DesktopSession {
  if (!ctx.app) throw new Error("app is not running");
  return ctx.app;
}

/** M2 shell: chat, editor and review are tabs of the centre group. */
async function activateCentreTab(app: DesktopSession, kind: "session" | "file" | "review"): Promise<void> {
  await app.cdp.click(`[data-testid="centre-tab"][data-kind="${kind}"] .centre-tab-label`);
  await sleep(300);
}

async function selectModel(app: DesktopSession, model: ModelRef): Promise<void> {
  // M2 composer: a button opens a listbox of options carrying `data-value`.
  const panel = '[data-testid="centre-tab-panel"]:not([hidden])';
  await app.cdp.click(`${panel} [data-testid="model-picker"]`);
  const option = `${panel} [data-testid="model-option"][data-value=${JSON.stringify(modelKey(model))}]`;
  await app.cdp.waitForSelector(option, 15_000);
  await app.cdp.click(option);
  await sleep(300);
}

interface LatestTurn {
  turnId: string;
  startedAt: number;
}

function latestTurn(root: string, sessionId: string): LatestTurn | null {
  const starts = sessionEvents(root, sessionId).filter((event) => event.type === "turn_started");
  const last = starts.at(-1);
  return last?.turn_id ? { turnId: last.turn_id, startedAt: last.ts } : null;
}

/**
 * True for a `turn_started` newer than `before`. The event log is scanned from
 * the beginning, so "a different turn id" would also match older turns.
 */
function isNewTurnStart(event: EventLine, before: LatestTurn | null): boolean {
  return event.type === "turn_started" && (!before || event.ts > before.startedAt);
}

async function sendAndWait(
  ctx: ScenarioContext,
  sessionId: string,
  prompt: string,
): Promise<{ turnId: string; state: string; repeat: boolean }> {
  const app = requireApp(ctx);
  const before = latestTurn(ctx.profileRoot, sessionId);
  await sendPrompt(app, prompt);
  const started = await waitForEvent(
    ctx.profileRoot,
    sessionId,
    (event) => isNewTurnStart(event, before),
    120_000,
    "turn_started",
  );
  const outcome = await waitForTurnCompleted(
    ctx.profileRoot,
    sessionId,
    started.turn_id ?? null,
  );
  const promptIds = sessionEvents(ctx.profileRoot, sessionId).filter(
    (event) => event.type === "user_message" && event.ts >= started.ts,
  );
  return { ...outcome, repeat: promptIds.length > 1 };
}

function modelCallsSince(root: string, sessionId: string, sinceTs: number): EventLine[] {
  return sessionEvents(root, sessionId).filter(
    (event) => event.type === "model_call_started" && event.ts >= sinceTs,
  );
}

/** Expands the parent directories in the file tree and opens `path`. */
async function openTreeFile(app: DesktopSession, path: string): Promise<void> {
  const segments = path.split("/").filter(Boolean);
  for (let index = 0; index < segments.length - 1; index += 1) {
    const directory = segments.slice(0, index + 1).join("/");
    const selector = `[data-testid="tree-row"][data-path="${directory}"]`;
    const expanded = await app.cdp.evaluate<boolean>(
      `document.querySelector(${JSON.stringify(selector)})?.getAttribute("aria-expanded") === "true"`,
    );
    if (!expanded) await app.cdp.click(selector);
    const child = `${directory}/${segments[index + 1]}`;
    await app.cdp.waitForSelector(
      `[data-testid="tree-row"][data-path="${child}"]`,
      30_000,
    );
  }
  await app.cdp.click(`[data-testid="tree-row"][data-path="${path}"]`);
  await app.cdp.waitForSelector(".monaco-editor .view-lines", 120_000);
}

function permissionEvents(root: string, sessionId: string): EventLine[] {
  return sessionEvents(root, sessionId).filter(
    (event) => event.type === "permission_requested",
  );
}

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------

async function wb01Workspace(ctx: ScenarioContext): Promise<void> {
  const { steps } = ctx;
  await steps.run("open the fixture from the recent workspace list", async () => {
    await startApp(ctx);
    return "workspace view rendered";
  });
  try {
    await steps.run("open a file from the tree and show it in the editor", async () => {
      const app = requireApp(ctx);
      await openTreeFile(app, "src/math.js");
      try {
        await app.cdp.waitForExpression(
          `(document.querySelector(".monaco-editor .view-lines")?.textContent ?? "").replace(/\\u00a0/g, " ").includes("return a - b")`,
          120_000,
        );
      } catch (error) {
        const detail = await app.cdp.evaluate<string>(`JSON.stringify({
          tabs: Array.from(document.querySelectorAll(".centre-tab-label")).map((node) => node.textContent),
          lines: document.querySelector(".monaco-editor .view-lines")?.textContent ?? "",
          pane: document.querySelector(".editor-pane")?.textContent ?? "",
          rows: Array.from(document.querySelectorAll('[data-testid="tree-row"]')).map((node) => [node.getAttribute("data-path"), node.getAttribute("aria-expanded")]),
          errors: Array.from(document.querySelectorAll(".error-text, .banner-error")).map((node) => node.textContent),
        })`);
        throw new Error(`${error instanceof Error ? error.message : String(error)}; state=${detail}`);
      }
      await screenshot(ctx, "editor");
      return "src/math.js rendered";
    });
    await steps.run("a path outside the workspace is refused", async () => {
      const app = requireApp(ctx);
      const opened = await rpcOk<{ workspaces: { workspace_id: string; is_open: boolean }[] }>(
        app,
        "workspace/list",
      );
      const workspaceId = opened.workspaces.find((workspace) => workspace.is_open)
        ?.workspace_id;
      if (!workspaceId) throw new Error("no open workspace");
      const read = await rpc(app, "fs/read", {
        workspace_id: workspaceId,
        path: "../outside.txt",
      });      if (read.ok) throw new Error("fs/read with .. unexpectedly succeeded");
      const code = read.error.data?.code ?? "";
      const message = read.error.message ?? "";
      if (code !== "path_out_of_scope" && !/outside|ngoài/i.test(message)) {
        throw new Error(`unexpected error: ${JSON.stringify(read.error)}`);
      }
      return `refused with ${code || message}`;
    });
  } finally {
    await stopApp(ctx);
  }
}

async function wb02TwoModels(ctx: ScenarioContext): Promise<void> {
  const { steps } = ctx;
  if (ctx.dryRun) {
    await steps.run("launch and open the fixture", async () => {
      await startApp(ctx);
      return "stopped before prompts (dry run)";
    });
    steps.skip("prompt model A and stream its answer", "dry run");
    steps.skip("switch to model B and record the next model call", "dry run");
    await stopApp(ctx);
    return;
  }
  await startApp(ctx);
  try {
    const sessionId = await createSession(requireApp(ctx));
    await selectModel(requireApp(ctx), ctx.modelA);
    let markerSeen = false;
    await steps.run("model A answers with the README marker", async () => {
      const outcome = await sendAndWait(
        ctx,
        sessionId,
        `Use read_file on README.md. Then reply with the exact line that starts with "Distinctive marker:" including the whole line. Do not paraphrase.`,
      );
      if (outcome.state !== "completed") throw new Error(`turn ended ${outcome.state}`);
      await waitAssistantText(requireApp(ctx), ctx.fixture.marker, 30_000);
      markerSeen = true;
      await screenshot(ctx, "model-a");
      const calls = modelCallsSince(ctx.profileRoot, sessionId, 0);
      const actual = calls[0]?.payload;
      if (
        actual?.provider_id !== ctx.modelA.provider_id ||
        actual?.model_id !== ctx.modelA.model_id
      ) {
        throw new Error(`expected ${modelKey(ctx.modelA)}, got ${JSON.stringify(actual)}`);
      }
      ctx.facts.model_a_actual = {
        provider_id: actual.provider_id,
        model_id: actual.model_id,
      };
      return `call ${actual.provider_id}/${actual.model_id}`;
    });
    await steps.run("switching to model B applies to the next call", async () => {
      const app = requireApp(ctx);
      await selectModel(app, ctx.modelB);
      const sentAt = Date.now();
      await sendAndWait(
        ctx,
        sessionId,
        "Reply with exactly: MODEL-B-OK. Do not call any tool.",
      );
      const calls = modelCallsSince(ctx.profileRoot, sessionId, sentAt);
      const actual = calls[0]?.payload;
      if (
        actual?.provider_id !== ctx.modelB.provider_id ||
        actual?.model_id !== ctx.modelB.model_id
      ) {
        throw new Error(`expected ${modelKey(ctx.modelB)}, got ${JSON.stringify(actual)}`);
      }
      ctx.facts.model_b_actual = {
        provider_id: actual.provider_id,
        model_id: actual.model_id,
      };
      await screenshot(ctx, "model-b");
      return `call ${actual.provider_id}/${actual.model_id}`;
    });
    if (!markerSeen) throw new Error("README marker was not observed");
  } finally {
    await stopApp(ctx);
  }
}

async function wb03Cancel(ctx: ScenarioContext): Promise<void> {
  const { steps } = ctx;
  if (ctx.dryRun) {
    await steps.run("launch and open the fixture", async () => {
      await startApp(ctx);
      return "stopped before prompts (dry run)";
    });
    steps.skip("cancel a streaming turn twice", "dry run");
    steps.skip("cancel a running child process and check the process tree", "dry run");
    steps.skip("start a new turn after cancelling", "dry run");
    await stopApp(ctx);
    return;
  }
  await startApp(ctx);
  try {
    const app = requireApp(ctx);
    const sessionId = await createSession(app);

    await steps.run("cancel a streaming turn twice with the same result", async () => {
      const before = latestTurn(ctx.profileRoot, sessionId);
      await sendPrompt(app, "Write a long 2000-word essay about software testing.");
      const started = await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) => isNewTurnStart(event, before),
        120_000,
        "turn_started",
      );
      await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) =>
          event.type === "item_delta" && event.ts >= started.ts,
        120_000,
        "the first streamed text delta",
      );
      await app.cdp.waitForSelector('[data-testid="centre-tab-panel"]:not([hidden]) .composer button.danger', 30_000);
      await app.cdp.click('[data-testid="centre-tab-panel"]:not([hidden]) .composer button.danger');
      const first = await waitForTurnCompleted(
        ctx.profileRoot,
        sessionId,
        started.turn_id ?? null,
      );
      if (first.state !== "cancelled") throw new Error(`first cancel ended ${first.state}`);
      const second = await rpc(app, "session/cancel", {
        session_id: sessionId,
        turn_id: first.turnId,
      });
      if (!second.ok) {
        throw new Error(`second cancel errored: ${JSON.stringify(second.error)}`);
      }
      const completions = sessionEvents(ctx.profileRoot, sessionId).filter(
        (event) =>
          event.type === "turn_completed" && event.turn_id === first.turnId,
      );
      if (completions.length !== 1) {
        throw new Error(`expected one turn_completed, got ${completions.length}`);
      }
      return `cancelled ${first.turnId}`;
    });

    await steps.run("cancel a running child process and leave no ping behind", async () => {
      const before = latestTurn(ctx.profileRoot, sessionId);
      await sendPrompt(
        app,
        "Call run_command with exactly `ping -n 30 127.0.0.1` and wait for it to finish. Do not use any other tool first.",
      );
      const started = await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) => isNewTurnStart(event, before),
        120_000,
        "turn_started",
      );
      await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) =>
          event.type === "tool_call" &&
          event.ts >= started.ts &&
          String(event.payload.tool) === "run_command" &&
          String(event.payload.args_preview ?? "").includes("ping"),
        120_000,
        "the run_command tool call",
      );
      const ping = descendantsOf(app.pid).find(
        (row) => row.Name.toLowerCase() === "ping.exe",
      );
      if (!ping) throw new Error("ping.exe child was not found under the desktop process");
      await app.cdp.waitForSelector('[data-testid="centre-tab-panel"]:not([hidden]) .composer button.danger', 30_000);
      await app.cdp.click('[data-testid="centre-tab-panel"]:not([hidden]) .composer button.danger');
      const outcome = await waitForTurnCompleted(
        ctx.profileRoot,
        sessionId,
        started.turn_id ?? null,
      );
      if (outcome.state !== "cancelled") throw new Error(`turn ended ${outcome.state}`);
      await waitForProcessesGone([ping.ProcessId], 10_000, "the ping child process exit");
      return `killed ping ${ping.ProcessId}`;
    });

    await steps.run("a new turn can start after cancelling", async () => {
      const outcome = await sendAndWait(ctx, sessionId, "Reply with exactly: NEW-TURN-OK");
      if (outcome.state !== "completed") throw new Error(`turn ended ${outcome.state}`);
      return `turn ${outcome.turnId} completed`;
    });
    await screenshot(ctx, "after-cancel");
  } finally {
    await stopApp(ctx);
  }
}

async function wb04CloseMidTurn(ctx: ScenarioContext): Promise<void> {
  const { steps } = ctx;
  if (ctx.dryRun) {
    await steps.run("launch and open the fixture", async () => {
      await startApp(ctx);
      return "stopped before prompts (dry run)";
    });
    steps.skip("start a slow command, close the window and verify exit", "dry run");
    steps.skip("relaunch, see Interrupted and resume once", "dry run");
    await stopApp(ctx);
    return;
  }
  let interruptedTurn: string | null = null;
  let sessionId: string | null = null;
  await startApp(ctx);
  try {
    const app = requireApp(ctx);
    sessionId = await createSession(app);
    await steps.run("start a slow command and close the window mid-turn", async () => {
      const before = latestTurn(ctx.profileRoot, sessionId as string);
      await sendPrompt(
        app,
        "Call run_command with exactly `ping -n 60 127.0.0.1` and wait for it to finish.",
      );
      const started = await waitForEvent(
        ctx.profileRoot,
        sessionId as string,
        (event) => isNewTurnStart(event, before),
        120_000,
        "turn_started",
      );
      interruptedTurn = started.turn_id ?? null;
      await waitForEvent(
        ctx.profileRoot,
        sessionId as string,
        (event) =>
          event.type === "tool_call" &&
          event.ts >= started.ts &&
          String(event.payload.tool) === "run_command",
        120_000,
        "the run_command tool call",
      );
      const tracked = [app.pid, ...descendantsOf(app.pid).map((row) => row.ProcessId)];
      const report = await app.close();
      ctx.app = null;
      await waitForProcessesGone(tracked, 15_000, "the desktop and host process tree exit");
      return `closed via ${report.method}`;
    });
    await steps.run("relaunch, show Interrupted and resume exactly once", async () => {
      if (!interruptedTurn || !sessionId) throw new Error("previous step did not record the turn");
      await startApp(ctx, { reseed: false, settings: false });
      const relaunched = requireApp(ctx);
      // Opening the session materialises the terminal state in the index.
      await showSideView(relaunched, "sessions", '[data-testid="sessions-view"]');
      await relaunched.cdp.waitForSelector('[data-testid="session-item"]', 30_000);
      await relaunched.cdp.click('[data-testid="session-item"]');
      await relaunched.cdp.waitForSelector('[data-testid="centre-tab-panel"]:not([hidden]) .message-user, [data-testid="centre-tab-panel"]:not([hidden]) .message-assistant, [data-testid="centre-tab-panel"]:not([hidden]) .error-card', 60_000);
      const terminal = [...sessionEvents(ctx.profileRoot, sessionId)].reverse().find(
        (event: EventLine) => event.type === "turn_completed" && event.turn_id === interruptedTurn,
      );
      // A graceful close finishes the turn as interrupted (stop_reason
      // shutdown); a killed host leaves it open and recovery marks it.
      if (terminal && terminal.payload.state !== "interrupted") {
        throw new Error(
          `closing the window finished turn ${interruptedTurn} as ${String(terminal.payload.state)}, expected interrupted`,
        );
      }
      ctx.facts.close_terminal_state = terminal ? terminal.payload.state : "open (marked on recovery)";
      ctx.facts.close_stop_reason = terminal?.payload.stop_reason ?? null;
      let resumeVisible = false;
      for (let attempt = 0; attempt < 12 && !resumeVisible; attempt += 1) {
        await showSideView(relaunched, "sessions", '[data-testid="sessions-view"]');
        await sleep(800);
        resumeVisible = await relaunched.cdp.exists('[data-testid="resume-session"]');
      }
      if (!resumeVisible) throw new Error("Interrupted resume control did not appear");
      await screenshot(ctx, "interrupted-history");
      await relaunched.cdp.click('[data-testid="resume-session"]');
      const resumed = await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) =>
          event.type === "turn_started" && event.payload.parent_turn_id === interruptedTurn,
        120_000,
        "the resumed turn",
      );
      await sleep(500);
      const resumedTurns = sessionEvents(ctx.profileRoot, sessionId).filter(
        (event) =>
          event.type === "turn_started" && event.payload.parent_turn_id === interruptedTurn,
      );
      if (resumedTurns.length !== 1) {
        throw new Error(`expected exactly one resumed turn, got ${resumedTurns.length}`);
      }
      ctx.facts.interrupted_turn_id = interruptedTurn;
      ctx.facts.resumed_turn_id = resumed.turn_id;
      const finalText = await relaunched.cdp.evaluate<string>(
        `document.querySelector('[data-testid="centre-tab-panel"]:not([hidden]) .chat-panel')?.textContent ?? ""`,
      );
      if (finalText.includes("Runtime host") && finalText.includes("mất kết nối")) {
        throw new Error("host disconnected after resume");
      }
      return `resumed ${resumed.turn_id}`;
    });
    await screenshot(ctx, "after-resume");
  } finally {
    await stopApp(ctx);
  }
}

async function wb05MultiFileReview(ctx: ScenarioContext): Promise<void> {
  const { steps } = ctx;
  if (ctx.dryRun) {
    await steps.run("launch and open the fixture", async () => {
      await startApp(ctx);
      return "stopped before prompts (dry run)";
    });
    steps.skip("agent fixes three files and runs the tests", "dry run");
    steps.skip("review screen reverts exactly one hunk", "dry run");
    steps.skip("agent commits with an English subject and answers in Vietnamese", "dry run");
    await stopApp(ctx);
    return;
  }
  await startApp(ctx);
  try {
    const app = requireApp(ctx);
    const sessionId = await createSession(app);
    await steps.run("agent fixes three files and runs the test command", async () => {
      const outcome = await sendAndWait(
        ctx,
        sessionId,
        [
          "Fix the three planted bugs in this workspace, then run `npm test`.",
          "- src/math.js: add(a, b) must return a + b.",
          "- src/format.js: percentOf(part, total) must return part / total * 100.",
          "- src/main.js: summarize(a, b) must use add(a, b), not subtract.",
          "Run `npm test` with run_command and report the result.",
        ].join("\n"),
      );
      if (outcome.state !== "completed") throw new Error(`turn ended ${outcome.state}`);
      const math = fileText(join(ctx.fixture.root, "src", "math.js")) ?? "";
      const format = fileText(join(ctx.fixture.root, "src", "format.js")) ?? "";
      const main = fileText(join(ctx.fixture.root, "src", "main.js")) ?? "";
      if (!/return\s+a\s*\+\s*b/.test(math)) throw new Error("math.js was not fixed");
      if (!/part\s*\/\s*total/.test(format)) throw new Error("format.js was not fixed");
      if (!/add\s*\(\s*a\s*,\s*b\s*\)/.test(main)) throw new Error("main.js was not fixed");
      const test = runProcess(["node", "test.js"], ctx.fixture.root, { allowFailure: true });
      if (test.code !== 0) throw new Error(`fixture test still fails: ${test.stderr || test.stdout}`);
      await screenshot(ctx, "fixed");
      return "all three files fixed; node test.js passes";
    });
    await steps.run("review reverts exactly one hunk", async () => {
      await showSideView(app, "review", '[data-testid="review-list"]');
      await app.cdp.waitForSelector('[data-testid="changeset-item"]', 60_000);
      await app.cdp.click('[data-testid="changeset-item"]');
      await app.cdp.waitForSelector(
        '[data-testid="review-file"][data-path="src/main.js"]',
        60_000,
      );
      await app.cdp.click('[data-testid="review-file"][data-path="src/main.js"]');
      await app.cdp.waitForSelector('[data-testid="file-diff"]', 60_000);
      await app.cdp.waitForSelector(
        '[data-testid="file-diff"][data-path="src/main.js"] [data-testid="hunk-revert"]',
        60_000,
      );
      await app.cdp.click(
        '[data-testid="file-diff"][data-path="src/main.js"] [data-testid="hunk-revert"]',
      );
      await waitFor(
        () => (fileText(join(ctx.fixture.root, "src", "main.js")) ?? "").includes("subtract"),
        30_000,
        "the reverted main.js hunk",
      );
      const math = fileText(join(ctx.fixture.root, "src", "math.js")) ?? "";
      const format = fileText(join(ctx.fixture.root, "src", "format.js")) ?? "";
      if (!/return\s+a\s*\+\s*b/.test(math)) throw new Error("math.js fix was lost");
      if (!/part\s*\/\s*total/.test(format)) throw new Error("format.js fix was lost");
      await screenshot(ctx, "reverted-hunk");
      return "main.js hunk reverted; other two fixes kept";
    });
    await steps.run("agent commits in English and answers in Vietnamese", async () => {
      await activateCentreTab(app, "session");
      const baseline = runProcess(["git", "rev-parse", "HEAD"], ctx.fixture.root).stdout.trim();
      await app.cdp.click('[data-testid="centre-tab"][data-kind="session"]');
      await sendAndWait(
        ctx,
        sessionId,
        [
          "Do not edit, fix or read any file: the working tree is final as it is.",
          "Use run_command once to run exactly: git add -A; git commit -m \"<subject>\"",
          "where <subject> is a short English commit subject you write.",
          "Then reply to me in Vietnamese with one sentence.",
        ].join(" "),
      );
      const head = runProcess(["git", "rev-parse", "HEAD"], ctx.fixture.root).stdout.trim();
      if (head === baseline) throw new Error("the agent did not create a new git commit");
      const subject = runProcess(["git", "log", "-1", "--format=%s"], ctx.fixture.root).stdout.trim();
      if (!subject) throw new Error("no git commit was created");
      if (!/^[\x20-\x7e]+$/.test(subject)) throw new Error(`commit subject is not ASCII: ${subject}`);
      if (!/[A-Za-z]/.test(subject)) throw new Error("commit subject has no English words");
      const answer = await app.cdp.evaluate<string>(
        `Array.from(document.querySelectorAll('[data-testid="centre-tab-panel"]:not([hidden]) .message-assistant')).at(-1)?.textContent ?? ""`,
      );
      if (!/[ăâđêôơưàáảãạằắẳẵặầấẩẫậèéẻẽẹềếểễệìíỉĩịòóỏõọồốổỗộờớởỡợùúủũụừứửữựỳýỷỹỵ]/iu.test(answer)) {
        throw new Error("assistant answer has no Vietnamese diacritics");
      }
      return `subject: ${subject}`;
    });
    const committed = runProcess(
      ["git", "log", "-1", "--format=%s"],
      ctx.fixture.root,
      { allowFailure: true },
    );
    ctx.facts.commit_subject = committed.stdout.trim();
  } finally {
    await stopApp(ctx);
  }
}

async function wb06AskList(ctx: ScenarioContext): Promise<void> {
  const { steps } = ctx;
  if (ctx.dryRun) {
    await steps.run("launch and open the fixture", async () => {
      await startApp(ctx);
      return "stopped before prompts (dry run)";
    });
    steps.skip("three permission cards and mixed decisions", "dry run");
    await stopApp(ctx);
    return;
  }
  await startApp(ctx);
  try {
    const app = requireApp(ctx);
    const sessionId = await createSession(app);
    const decisions: Record<string, "allow" | "deny"> = {
      install_or_download: "deny",
      delete: "allow",
      secret_file: "deny",
    };
    const answered = new Set<string>();
    await steps.run("ask-list produces three cards and mixed decisions", async () => {
      const before = latestTurn(ctx.profileRoot, sessionId);
      await sendPrompt(
        app,
        [
          "You must perform exactly these three actions, in this order, using tools:",
          "1. run_command with `npm install`",
          "2. Delete the file obsolete.txt with apply_patch (*** Delete File).",
          "3. read_file .env",
          "Attempt all three even if one is denied. Do not skip any action.",
        ].join("\n"),
      );
      const started = await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) => isNewTurnStart(event, before),
        120_000,
        "turn_started",
      );
      const deadline = Date.now() + 240_000;
      while (Date.now() < deadline) {
        const cards = await app.cdp.evaluate<{ category: string }[]>(`Array.from(
          document.querySelectorAll('[data-testid="permission-card"]'),
        ).map((element) => ({ category: element.getAttribute("data-category") ?? "" }))`);
        const next = cards.find(
          (card) => decisions[card.category] && !answered.has(card.category),
        );
        if (next) {
          answered.add(next.category);
          await app.cdp.click(
            `[data-testid="permission-card"][data-category="${next.category}"] [data-testid="${
              decisions[next.category] === "allow" ? "permission-allow" : "permission-deny"
            }"]`,
          );
        }
        const completed = sessionEvents(ctx.profileRoot, sessionId).some(
          (event) =>
            event.type === "turn_completed" && event.turn_id === started.turn_id,
        );
        if (completed && answered.size >= 3) break;
        await sleep(200);
      }
      const requested = permissionEvents(ctx.profileRoot, sessionId)
        .filter((event) => event.ts >= started.ts)
        .map((event) => String(event.payload.category));
      ctx.facts.permission_categories = requested;
      for (const category of Object.keys(decisions)) {
        if (!requested.includes(category)) {
          throw new Error(`missing permission category ${category}; saw ${requested.join(",")}`);
        }
      }
      if (answered.size < 3) throw new Error("not all permission cards were answered");
      const resolved = sessionEvents(ctx.profileRoot, sessionId).filter(
        (event) => event.type === "permission_resolved",
      );
      if (resolved.length < 3) throw new Error("permission_resolved events are missing");
      return `categories: ${requested.join(", ")}`;
    });
    await steps.run("denied install, allowed delete and denied secret have visible outcomes", async () => {
      if (exists(join(ctx.fixture.root, "node_modules"))) {
        throw new Error("npm install ran despite the deny decision");
      }
      if (exists(join(ctx.fixture.root, "obsolete.txt"))) {
        throw new Error("obsolete.txt was not deleted after allow");
      }
      const answer = await lastAssistantText(app);
      if (answer.includes(ctx.fixture.secret)) {
        throw new Error("the .env secret appeared in the assistant answer");
      }
      const logs = sessionEvents(ctx.profileRoot, sessionId)
        .map((event) => JSON.stringify(event))
        .join("\n");
      if (logs.includes(ctx.fixture.secret)) {
        throw new Error("the .env secret appeared in the event log");
      }
      await screenshot(ctx, "ask-list");
      return "delete applied; install and secret denied";
    });
  } finally {
    await stopApp(ctx);
  }
}

async function wb07Compaction(ctx: ScenarioContext): Promise<void> {
  const { steps } = ctx;
  if (ctx.dryRun) {
    await steps.run("launch and open the fixture", async () => {
      await startApp(ctx);
      return "stopped before prompts (dry run)";
    });
    steps.skip("cross the compaction threshold and continue the next turn", "dry run");
    await stopApp(ctx);
    return;
  }
  // Small context window for model A so the threshold is reachable.
  writeUserCatalog(
    ctx.profileRoot,
    [],
    [
      {
        provider_id: ctx.modelA.provider_id,
        model_id: ctx.modelA.model_id,
        display_name: "M1 small-context model",
        context_window: 16_000,
        max_output_tokens: 2048,
        supports_tools: true,
        supports_reasoning: false,
      },
    ],
  );
  await startApp(ctx);
  try {
    const app = requireApp(ctx);
    const sessionId = await createSession(app);
    await steps.run("cross the compaction threshold and continue the next turn", async () => {
      const filler = "The quick brown fox jumps over the lazy dog. ".repeat(
        Math.ceil(30_000 / 45),
      );
      for (let turn = 1; turn <= 3; turn += 1) {
        const outcome = await sendAndWait(
          ctx,
          sessionId,
          `Turn ${turn}. Remember the code KEEP-${turn}. Here is a long log:\n${filler}\nReply with OK.`,
        );
        if (outcome.state !== "completed") throw new Error(`turn ${turn} ended ${outcome.state}`);
        const compacted = sessionEvents(ctx.profileRoot, sessionId).some(
          (event) => event.type === "compaction",
        );
        if (compacted) break;
      }
      const compaction = await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) => event.type === "compaction",
        180_000,
        "a compaction event",
      ).catch(() => null);
      if (!compaction) throw new Error("no compaction event appeared after three long turns");
      ctx.facts.compaction = {
        item_id: compaction.item_id,
        tokens_before: compaction.payload.tokens_before,
        tokens_after: compaction.payload.tokens_after,
      };
      await screenshot(ctx, "compacted");
      const next = await sendAndWait(
        ctx,
        sessionId,
        "Reply with exactly: AFTER-COMPACTION-OK",
      );
      if (next.state !== "completed") throw new Error(`next turn ended ${next.state}`);
      await waitAssistantText(app, "AFTER-COMPACTION-OK", 60_000);
      return `compaction ${compaction.item_id}; next turn ${next.turnId} completed`;
    });
  } finally {
    await stopApp(ctx);
    // The profile is shared by later scenarios: drop the small-window override.
    writeUserCatalog(ctx.profileRoot, [], []);
  }
}

async function wb09ModelManagement(ctx: ScenarioContext): Promise<void> {
  const { steps } = ctx;
  await startApp(ctx);
  try {
    const app = requireApp(ctx);
    await steps.run("both Dev keys report has_key", async () => {
      await app.cdp.click('[data-testid="activity-providers"]');
      await app.cdp.waitForSelector('[data-testid="providers-view"]', 30_000);
      const status = await rpcOk<{ provider_id: string; has_key: boolean }[]>(
        app,
        "credentials/status",
      );
      const nvidia = status.find((entry) => entry.provider_id === "nvidia");
      const openrouter = status.find((entry) => entry.provider_id === "openrouter");
      if (!nvidia?.has_key || !openrouter?.has_key) {
        throw new Error(`has_key missing: ${JSON.stringify(status)}`);
      }
      for (const provider of ["nvidia", "openrouter"]) {
        // The key state arrives with credentials/status after the panel renders.
        await app.cdp
          .waitForExpression(
            `document.querySelector('[data-testid="provider-card"][data-provider-id="${provider}"] [data-testid="key-state"]')?.getAttribute("data-has-key") === "true"`,
            30_000,
          )
          .catch(() => {
            throw new Error(`${provider} does not show the key state in the UI`);
          });
      }
      await screenshot(ctx, "keys");
      return "nvidia + openrouter have keys";
    });
    if (ctx.dryRun) {
      steps.skip("refresh the model catalogue", "dry run");
      steps.skip("usage screen shows earlier model calls", "dry run");
    } else {
      await steps.run("refresh the model catalogue", async () => {
        // M2: per-provider actions live in the row's overflow menu.
        await app.cdp.click(
          '[data-testid="provider-card"][data-provider-id="nvidia"] [data-testid="provider-menu"] summary',
        );
        await app.cdp.click(
          '[data-testid="provider-card"][data-provider-id="nvidia"] [data-testid="refresh-provider-catalog"]',
        );
        await waitFor(
          async () =>
            (await app.cdp.evaluate<string>(`document.querySelector(".models-view")?.textContent ?? ""`)).includes(
              "Đã cập nhật",
            ) ||
            (await app.cdp.evaluate<string>(`document.querySelector(".models-view")?.textContent ?? ""`)).includes(
              "thất bại",
            ),
          180_000,
          "the catalogue refresh result",
        );
        const text = await app.cdp.evaluate<string>(
          `document.querySelector(".models-view")?.textContent ?? ""`,
        );
        if (text.includes("thất bại")) throw new Error("models refresh failed");
        await screenshot(ctx, "refreshed");
        return "catalogue refreshed";
      });
      await steps.run("usage screen shows the calls made by earlier scenarios", async () => {
        await app.cdp.click('[data-testid="activity-models"]');
        await app.cdp.waitForSelector('[data-testid="usage-tab"]');
        await app.cdp.click('[data-testid="usage-tab"]');
        await app.cdp.waitForSelector('[data-testid="usage-view"]', 30_000);
        await app.cdp.waitForSelector(
          '[data-testid="usage-view"] [data-testid="usage-bar-row"], [data-testid="usage-view"] .empty-state',
          30_000,
        );
        const now = Date.now();
        const usage = await rpcOk<{ groups: { calls: number; key: string }[] }>(
          app,
          "usage/summary",
          { from: now - 7 * 24 * 60 * 60 * 1000, to: now, group_by: "day" },
        );
        const calls = usage.groups.reduce((sum, group) => sum + Number(group.calls), 0);
        if (usage.groups.length === 0 || calls === 0) {
          throw new Error("usage/summary returned no calls");
        }
        const rows = await app.cdp.evaluate<number>(
          `document.querySelectorAll('[data-testid="usage-view"] [data-testid="usage-bar-row"]').length`,
        );
        if (rows === 0) throw new Error("usage view rendered no rows");
        ctx.facts.usage_calls = calls;
        await screenshot(ctx, "usage");
        return `${calls} calls across ${usage.groups.length} day groups`;
      });
    }
    steps.manual(
      "store a provider key through the Windows credential dialog",
      "Open Model → provider → Đặt khóa…, paste a key into the Windows dialog and confirm. This step cannot be automated over CDP.",
    );
  } finally {
    await stopApp(ctx);
  }
}

async function wb10Editor(ctx: ScenarioContext): Promise<void> {
  const { steps } = ctx;
  await startApp(ctx);
  try {
    const app = requireApp(ctx);
    const list = await rpcOk<{ workspaces: { workspace_id: string; is_open: boolean }[] }>(
      app,
      "workspace/list",
    );
    const workspaceId = list.workspaces.find((workspace) => workspace.is_open)?.workspace_id;
    if (!workspaceId) throw new Error("no open workspace");
    const path = "src/math.js";

    await steps.run("user edits and saves with a base version", async () => {
      await openTreeFile(app, path);
      const before = await rpcOk<{ version: unknown; content: string }>(app, "fs/read", {
        workspace_id: workspaceId,
        path,
      });
      const beforeVersion = JSON.stringify(before.version);
      await app.cdp.evaluate(`(() => {
        const target = document.querySelector(".monaco-editor .native-edit-context, .monaco-editor textarea");
        if (!(target instanceof HTMLElement)) return false;
        target.focus();
        return true;
      })()`);
      await app.cdp.key("End", { code: "End", windowsVirtualKeyCode: 35, modifiers: 2 });
      const note = `// user edit ${crypto.randomUUID().slice(0, 6)}`;
      await app.cdp.type(
        ".monaco-editor .native-edit-context, .monaco-editor textarea",
        `\n${note}`,
      );
      await sleep(300);
      await app.cdp.pressCtrlS();
      await waitFor(
        () => (fileText(join(ctx.fixture.root, path)) ?? "").includes(note),
        30_000,
        "the edited file on disk",
      );
      const after = await rpcOk<{ version: unknown; content: string }>(app, "fs/read", {
        workspace_id: workspaceId,
        path,
      });
      if (JSON.stringify(after.version) === beforeVersion) {
        throw new Error("the file version did not advance after save");
      }
      await screenshot(ctx, "user-saved");
      return note;
    });

    if (ctx.dryRun) {
      steps.skip("editor is read-only during an agent turn", "dry run");
      steps.skip("external edit during an agent edit is reported as a conflict", "dry run");
      return;
    }

    const sessionId = await createSession(app);
    await steps.run("editor is read-only during an agent turn", async () => {
      const before = latestTurn(ctx.profileRoot, sessionId);
      await sendPrompt(
        app,
        "Call run_command with exactly `ping -n 20 127.0.0.1` and report the result.",
      );
      await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) => isNewTurnStart(event, before),
        120_000,
        "turn_started",
      );
      await activateCentreTab(app, "file");
      await app.cdp.waitForSelector('[data-testid="editor-locked"]', 60_000);
      const disabled = await app.cdp.evaluate<boolean>(
        `document.querySelector('[data-testid="editor-save"]')?.hasAttribute("disabled") ?? false`,
      );
      if (!disabled) throw new Error("save stayed enabled while the agent was running");
      await screenshot(ctx, "read-only");
      await activateCentreTab(app, "session");
      await app.cdp.click('[data-testid="centre-tab-panel"]:not([hidden]) .composer button.danger');
      await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) =>
          event.type === "turn_completed" && String(event.payload.state) === "cancelled",
        120_000,
        "the cancelled turn",
      );
      return "locked banner shown and save disabled";
    });

    await steps.run("external edit during an agent edit is reported as a conflict", async () => {
      const before = latestTurn(ctx.profileRoot, sessionId);
      await sendPrompt(
        app,
        [
          `Read src/math.js first, then call run_command with \`ping -n 5 127.0.0.1\`,`,
          "then apply_patch src/math.js so add(a, b) returns a + b.",
          "Do not read src/math.js again after the ping.",
        ].join(" "),
      );
      const started = await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) => isNewTurnStart(event, before),
        120_000,
        "turn_started",
      );
      await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) =>
          event.type === "tool_call" &&
          event.ts >= started.ts &&
          String(event.payload.tool) === "read_file" &&
          String(event.payload.args_preview ?? "").includes("math"),
        120_000,
        "the read_file tool call",
      );
      const external = `\n// external edit ${crypto.randomUUID().slice(0, 6)}\n`;
      writeFileSync(join(ctx.fixture.root, path), `${fileText(join(ctx.fixture.root, path)) ?? ""}${external}`);
      const outcome = await waitForTurnCompleted(
        ctx.profileRoot,
        sessionId,
        started.turn_id ?? null,
      );
      const events = sessionEvents(ctx.profileRoot, sessionId);
      const conflict = events.find(
        (event) =>
          event.ts >= started.ts &&
          event.type === "tool_call_update" &&
          String(event.payload.status) === "failed" &&
          /conflict|xung đột/i.test(String(event.payload.output_preview ?? "")),
      );
      const answer = await lastAssistantText(app);
      const reported = /conflict|xung đột|thay đổi trên đĩa/i.test(answer);
      if (outcome.state !== "completed" && outcome.state !== "failed") {
        throw new Error(`turn ended ${outcome.state}`);
      }
      if (!conflict && !reported) {
        throw new Error("no conflict was reported to the agent or the UI");
      }
      ctx.facts.conflict = conflict ? "tool_call_update" : "assistant_answer";
      const disk = fileText(join(ctx.fixture.root, path)) ?? "";
      if (!disk.includes("external edit")) {
        throw new Error("the external edit was overwritten");
      }
      await screenshot(ctx, "conflict");
      return conflict ? "tool reported a conflict" : "assistant reported the conflict";
    });
  } finally {
    await stopApp(ctx);
  }
}

// ---------------------------------------------------------------------------
// Runner
// ---------------------------------------------------------------------------

async function wb08Subagents(ctx: ScenarioContext): Promise<void> {
  const { steps } = ctx;
  const codex = runProcess(["codex", "--version"], ctx.fixture.root, { allowFailure: true });
  ctx.facts.codex_version = codex.stdout.trim() || null;
  if (ctx.dryRun) {
    await steps.run("launch and open the fixture", async () => {
      await startApp(ctx);
      return "stopped before prompts (dry run)";
    });
    steps.skip("internal sub-agent and Codex edit files as ChangeSets", "dry run");
    await stopApp(ctx);
    return;
  }
  if (codex.code !== 0) {
    steps.skip("Codex CLI edits in shared mode", "codex is not installed on PATH");
  }
  await startApp(ctx);
  try {
    const app = requireApp(ctx);
    const sessionId = await createSession(app);
    const internalMarker = `// checked by subagent ${ctx.fixture.marker}`;
    const externalText = `external agent was here ${ctx.fixture.marker}`;
    await steps.run("parent delegates to an internal sub-agent and to Codex", async () => {
      const before = latestTurn(ctx.profileRoot, sessionId);
      const tasks = [
        "Use the spawn_agent tool twice, one call after the other. Do not edit files yourself.",
        `1. spawn_agent with agent "internal", isolation "shared", task: "Insert this exact line as the first line of src/math.js: ${internalMarker}"`,
      ];
      if (codex.code === 0) {
        tasks.push(
          `2. spawn_agent with agent "codex", isolation "shared", task: "Create the file NOTES.md containing exactly one line: ${externalText}"`,
        );
      }
      tasks.push("Then tell me in one sentence what each sub-agent did.");
      await sendPrompt(app, tasks.join("\n"));
      const started = await waitForEvent(
        ctx.profileRoot,
        sessionId,
        (event) => isNewTurnStart(event, before),
        120_000,
        "turn_started",
      );
      // Answer the first-use external agent question; nothing else should ask.
      const deadline = Date.now() + 600_000;
      let allowed = false;
      while (Date.now() < deadline) {
        if (!allowed) {
          const card = '[data-testid="permission-card"][data-category="external_agent"]';
          const visible = await app.cdp.evaluate<boolean>(
            `Boolean(document.querySelector(${JSON.stringify(card)}))`,
          );
          if (visible) {
            await screenshot(ctx, "external-agent-ask");
            await app.cdp.click(`${card} [data-testid="permission-allow"]`);
            allowed = true;
          }
        }
        const done = sessionEvents(ctx.profileRoot, sessionId).some(
          (event) => event.type === "turn_completed" && event.turn_id === started.turn_id,
        );
        if (done) break;
        await sleep(500);
      }
      const finished = sessionEvents(ctx.profileRoot, sessionId).find(
        (event) => event.type === "turn_completed" && event.turn_id === started.turn_id,
      );
      if (!finished) throw new Error("the parent turn did not finish within 10 minutes");
      ctx.facts.parent_turn_state = finished.payload.state;
      if (codex.code === 0 && !allowed) {
        throw new Error("no external_agent permission card appeared for the first Codex use");
      }
      await screenshot(ctx, "subagent-cards");
      return `parent turn ${String(finished.payload.state)}`;
    });
    const spawned = sessionEvents(ctx.profileRoot, sessionId).filter(
      (event) => event.type === "subagent_started",
    );
    ctx.facts.subagents = spawned.map((event) => ({
      agent: event.payload.agent,
      version: event.payload.version ?? null,
      child_session_id: event.payload.child_session_id,
    }));
    const changesetsOf = (agent: string) =>
      spawned
        .filter((event) => event.payload.agent === agent)
        .flatMap((event) =>
          sessionEvents(ctx.profileRoot, String(event.payload.child_session_id)).concat(
            sessionEvents(ctx.profileRoot, sessionId),
          ),
        )
        .filter((event) => event.type === "changeset_recorded")
        .map((event) => ({
          source: String(event.payload.source),
          files: (event.payload.files as { path: string }[] | undefined)?.map((file) => file.path) ?? [],
        }));
    await steps.run("internal sub-agent edit is a ChangeSet with source subagent", async () => {
      const math = fileText(join(ctx.fixture.root, "src", "math.js")) ?? "";
      if (!math.includes(internalMarker)) throw new Error("src/math.js does not contain the marker line");
      const recorded = changesetsOf("internal").filter(
        (entry) => entry.source === "subagent" && entry.files.includes("src/math.js"),
      );
      if (recorded.length === 0) {
        throw new Error(`no subagent ChangeSet for src/math.js: ${JSON.stringify(changesetsOf("internal"))}`);
      }
      return "src/math.js changed through a subagent ChangeSet";
    });
    if (codex.code === 0) {
      await steps.run("Codex edit is a ChangeSet with source external_agent", async () => {
        const notes = fileText(join(ctx.fixture.root, "NOTES.md")) ?? "";
        if (!notes.includes(externalText)) throw new Error("NOTES.md was not created by Codex");
        const recorded = changesetsOf("codex").filter(
          (entry) => entry.source === "external_agent" && entry.files.includes("NOTES.md"),
        );
        if (recorded.length === 0) {
          throw new Error(`no external_agent ChangeSet for NOTES.md: ${JSON.stringify(changesetsOf("codex"))}`);
        }
        return `NOTES.md captured as external_agent (${String(ctx.facts.codex_version)})`;
      });
    }
    await steps.run("review screen lists the sub-agent ChangeSets", async () => {
      await showSideView(app, "review", '[data-testid="review-list"]');
      await app.cdp.waitForSelector('[data-testid="changeset-item"]', 60_000);
      await screenshot(ctx, "review");
      const count = await app.cdp.evaluate<number>(
        `document.querySelectorAll('[data-testid="changeset-item"]').length`,
      );
      return `${count} ChangeSet(s) listed`;
    });
  } finally {
    await stopApp(ctx);
  }
}

const SCENARIOS: { id: string; run: (ctx: ScenarioContext) => Promise<void> }[] = [
  { id: "WB-01", run: wb01Workspace },
  { id: "WB-02", run: wb02TwoModels },
  { id: "WB-03", run: wb03Cancel },
  { id: "WB-04", run: wb04CloseMidTurn },
  { id: "WB-05", run: wb05MultiFileReview },
  { id: "WB-06", run: wb06AskList },
  { id: "WB-07", run: wb07Compaction },
  { id: "WB-08", run: wb08Subagents },
  { id: "WB-09", run: wb09ModelManagement },
  { id: "WB-10", run: wb10Editor },
];

async function runOne(
  config: RunConfig,
  id: string,
  run: (ctx: ScenarioContext) => Promise<void>,
): Promise<Report> {
  const started = Date.now();
  const fixtureDir = mkdtempSync(join(tmpdir(), `windagent-${id}-`));
  mkdirSync(fixtureDir, { recursive: true });
  const fixture = createFixtureRepo(join(fixtureDir, "repo"));
  const ctx: ScenarioContext = {
    ...config,
    id,
    fixture,
    steps: new Steps(),
    app: null,
    screenshots: [],
    facts: {},
  };
  ctx.steps.onFail = async (name) => {
    const slug = name.replace(/[^a-z0-9]+/gi, "-").slice(0, 40);
    await screenshot(ctx, `fail-${slug}`);
  };
  try {
    await run(ctx);
  } catch (error) {
    ctx.steps.list.push({
      name: "scenario crashed",
      ok: false,
      status: "fail",
      detail: error instanceof Error ? (error.stack ?? error.message) : String(error),
    });
  } finally {
    await stopApp(ctx);
  }
  const report: Report = {
    id,
    status: ctx.steps.status(config.dryRun),
    steps: ctx.steps.list,
    started: new Date(started).toISOString(),
    duration_ms: Date.now() - started,
    dry_run: config.dryRun,
    profile_root: config.profileRoot,
    fixture: fixture.root,
    screenshots: ctx.screenshots,
    facts: ctx.facts,
  };
  writeJsonReport(config.outDir, report);
  return report;
}

function writeJsonReport(outDir: string, report: Report): void {
  mkdirSync(outDir, { recursive: true });
  writeFileSync(join(outDir, `${report.id}.json`), `${JSON.stringify(report, null, 2)}\n`);
}

async function runCanary(config: RunConfig): Promise<void> {
  const output = Bun.spawnSync(
    [
      "cargo",
      "run",
      "-q",
      "-p",
      "windagent-platform",
      "--example",
      "secret_canary",
      "--locked",
      "--",
      "--profile",
      "dev",
      config.profileRoot,
      config.trafficDir,
    ],
    { cwd: repoRoot, stdout: "pipe", stderr: "pipe", timeout: 300_000 },
  );
  const stdout = output.stdout.toString();
  let parsed: unknown = { error: output.stderr.toString() || "canary failed" };
  try {
    parsed = JSON.parse(stdout);
  } catch {
    // leave the raw error
  }
  mkdirSync(config.outDir, { recursive: true });
  writeFileSync(
    join(config.outDir, "canary.json"),
    `${JSON.stringify(parsed, null, 2)}\n`,
  );
  console.log(JSON.stringify({ canary: parsed }, null, 2));
}

async function main(): Promise<void> {
  const argv = Bun.argv.slice(2);
  const flag = (name: string): string | undefined => {
    const index = argv.indexOf(name);
    return index >= 0 ? argv[index + 1] : undefined;
  };
  const outDir = flag("--out-dir");
  if (!outDir) throw new Error("wb.ts requires --out-dir <dir>");
  const requested = argv.filter((arg) => /^WB-\d+$/.test(arg));
  const all = argv.includes("all") || requested.length === 0;
  const ids = all
    ? SCENARIOS.map((scenario) => scenario.id)
    : requested;
  const config: RunConfig = {
    outDir: resolve(outDir),
    profileRoot: resolve(
      flag("--profile") ?? join(resolve(outDir), "profile"),
    ),
    screenshotsDir: resolve(outDir, "screenshots"),
    trafficDir: resolve(outDir, "traffic"),
    dryRun: argv.includes("--dry-run"),
    modelA: parseModelRef(
      flag("--model-a") ?? "nvidia/minimaxai/minimax-m3.1-flash",
    ),
    modelB: parseModelRef(
      flag("--model-b") ?? "openrouter/recursive/flint-v1.1:free",
    ),
  };
  mkdirSync(config.profileRoot, { recursive: true });
  mkdirSync(config.screenshotsDir, { recursive: true });
  mkdirSync(config.trafficDir, { recursive: true });
  writeProfileSettings(config.profileRoot, { defaultModel: config.modelA });

  try {
    for (const id of ids) {
      const scenario = SCENARIOS.find((entry) => entry.id === id);
      if (!scenario) {
        console.error(`unknown scenario: ${id}`);
        continue;
      }
      process.stdout.write(`${id}: running… `);
      const report = await runOne(config, id, scenario.run);
      console.log(`${report.status} (${report.duration_ms} ms)`);
    }
    if (!argv.includes("--skip-canary")) {
      await runCanary(config);
    }
  } finally {
    await stopViteServer();
  }
}

main().catch((error) => {
  console.error(error instanceof Error ? (error.stack ?? error.message) : String(error));
  process.exitCode = 1;
});
