/**
 * M2 acceptance scenarios against the real dev desktop app (WebView2 CDP),
 * with real providers and local services. Run by hand on the dev machine.
 *
 * Usage:
 *   bun scripts/m2/wb.ts [WB-M2-01 ... | all] --out-dir <dir> [--model provider/model]
 *
 *   WB-M2-01  auto model: the composer's "Tự động" entry routes a turn through
 *             the Ollama classifier and shows the decision in the turn header
 *   WB-M2-02  web_search: the agent searches the web (Exa first), and the chat
 *             shows the untrusted label and citations
 *   WB-M2-03  browser: the agent opens a page in Microsoft Edge with the
 *             WindAgent profile and reads its title; the Browser tab shows it
 *   WB-M2-04  models: Ollama status with the GPU, and "Kiểm tra khóa" on the
 *             chat provider succeeds
 *
 * Keys come from the dev credential namespace the dev build uses; nothing
 * here reads or prints a key. Every scenario writes `<out-dir>/<id>.json` and
 * screenshots under `<out-dir>/screenshots/`.
 */

import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { launch, stopViteServer, type DesktopSession } from "../m1/cdp";
import {
  createFixtureRepo,
  createSession,
  type EventLine,
  openRecentWorkspace,
  profilePath,
  readJson,
  rpcOk,
  seedWorkspaces,
  sendPrompt,
  sessionEvents,
  showSideView,
  sleep,
  waitFor,
  writeJson,
  writeProfileSettings,
} from "../m1/support";

interface ModelRef {
  provider_id: string;
  model_id: string;
}

interface Step {
  name: string;
  ok: boolean;
  detail: string;
}

interface Context {
  id: string;
  outDir: string;
  profileRoot: string;
  model: ModelRef;
  app: DesktopSession | null;
  steps: Step[];
  facts: Record<string, unknown>;
  screenshots: string[];
}

const PANEL = '[data-testid="centre-tab-panel"]:not([hidden])';
const DECISION_MODEL = "tev1:4b-q4_K_M";

function step(ctx: Context, name: string, ok: boolean, detail: string): void {
  ctx.steps.push({ name, ok, detail });
  console.log(`  [${ok ? "OK" : "FAIL"}] ${name} — ${detail}`);
}

async function screenshot(ctx: Context, name: string): Promise<void> {
  if (!ctx.app) return;
  const path = join(ctx.outDir, "screenshots", `${ctx.id}-${name}.png`);
  await ctx.app.cdp.screenshot(path);
  ctx.screenshots.push(path);
}

function app(ctx: Context): DesktopSession {
  if (!ctx.app) throw new Error("app is not running");
  return ctx.app;
}

/**
 * Settings are written before launch: the desktop saves its layout with a full
 * settings/update, so the profile file is the reliable place to configure a
 * scenario (changing settings over RPC behind the UI is not what a user does).
 */
async function start(ctx: Context, extra: Record<string, unknown> = {}): Promise<string> {
  const fixture = createFixtureRepo(join(ctx.outDir, "fixtures", ctx.id));
  seedWorkspaces(ctx.profileRoot, [{ root: fixture.root, name: "fixture" }]);
  writeProfileSettings(ctx.profileRoot, { defaultModel: ctx.model });
  const path = profilePath(ctx.profileRoot, "config", "settings.json");
  writeJson(path, { ...readJson<Record<string, unknown>>(path), ...extra });
  ctx.app = await launch({ mode: "dev", profileRoot: ctx.profileRoot });
  await openRecentWorkspace(ctx.app);
  return createSession(ctx.app);
}

async function pickModel(ctx: Context, value: string): Promise<void> {
  await app(ctx).cdp.click(`${PANEL} [data-testid="model-picker"]`);
  const option = `${PANEL} [data-testid="model-option"][data-value=${JSON.stringify(value)}]`;
  await app(ctx).cdp.waitForSelector(option, 15_000);
  await app(ctx).cdp.click(option);
  await sleep(300);
}

/**
 * Sends a prompt and waits for that turn to complete, allowing any permission
 * card that appears on the way (the scenarios only ask for read-only actions).
 */
async function runTurn(
  ctx: Context,
  sessionId: string,
  prompt: string,
  timeoutMs = 300_000,
): Promise<{ turnId: string; state: string; events: EventLine[]; allowed: number }> {
  const before = Date.now();
  await sendPrompt(app(ctx), prompt);
  let allowed = 0;
  const done = await waitFor(
    async () => {
      const clicked = await app(ctx).cdp.evaluate<boolean>(`(() => {
        const button = document.querySelector('[data-testid="permission-allow"], [data-testid="browser-ask-allow"]');
        if (!(button instanceof HTMLButtonElement) || button.disabled) return false;
        button.click();
        return true;
      })()`);
      if (clicked) allowed += 1;
      const events = sessionEvents(ctx.profileRoot, sessionId).filter((event) => event.ts >= before - 1_000);
      const started = events.find((event) => event.type === "turn_started");
      if (!started) return null;
      const completed = events.find(
        (event) => event.type === "turn_completed" && event.turn_id === started.turn_id,
      );
      return completed ? { started, completed, events } : null;
    },
    timeoutMs,
    "turn completed",
    500,
  );
  return {
    turnId: done.started.turn_id ?? "",
    state: String(done.completed.payload.state ?? ""),
    events: done.events,
    allowed,
  };
}

async function lastAnswer(ctx: Context): Promise<string> {
  return app(ctx).cdp.evaluate<string>(`(() => {
    const items = document.querySelectorAll('${PANEL} .message-assistant');
    const last = items[items.length - 1];
    return last ? (last.textContent ?? "") : "";
  })()`);
}

function modelCalls(events: EventLine[]): string[] {
  return events
    .filter((event) => event.type === "model_call_started")
    .map((event) => `${event.payload.provider_id}/${event.payload.model_id}`);
}

// ---------------------------------------------------------------------------

async function wbAuto(ctx: Context): Promise<void> {
  const model = ctx.model;
  const session = await start(ctx, {
    auto_model: {
      classifier: { backend: "ollama", model: DECISION_MODEL },
      deadline_ms: 1500,
      tiers: { light: [model], standard: [model], strong: [model] },
    },
  });
  await pickModel(ctx, "auto|auto");
  const picked = await app(ctx).cdp.text(`${PANEL} [data-testid="model-picker"]`);
  step(ctx, "pick “Tự động” in the composer", /tự động/i.test(picked), `picker shows ${picked.trim()}`);

  const turn = await runTurn(ctx, session, "Chào bạn! Trả lời đúng một câu ngắn bằng tiếng Việt.");
  const routing = turn.events.find((event) => event.type === "routing_decided");
  const calls = modelCalls(turn.events);
  ctx.facts.routing = routing?.payload ?? null;
  ctx.facts.calls = calls;
  step(
    ctx,
    "the turn is routed by the auto model",
    turn.state === "completed" && routing !== undefined,
    routing
      ? `state ${turn.state}; source ${routing.payload.source}, tier ${routing.payload.tier}, task ${routing.payload.task_type}, ${routing.payload.latency_ms} ms`
      : `state ${turn.state}; no routing_decided event`,
  );
  step(
    ctx,
    "the chosen model answers",
    calls.includes(`${ctx.model.provider_id}/${ctx.model.model_id}`),
    `calls ${calls.join(", ") || "(none)"}`,
  );
  const header = await app(ctx).cdp.evaluate<{ label: string; title: string }>(`(() => {
    const models = document.querySelectorAll('${PANEL} [data-testid="turn-header"] .turn-model');
    const last = models[models.length - 1];
    return { label: last?.textContent ?? "", title: last?.getAttribute("title") ?? "" };
  })()`);
  ctx.facts.header = header;
  step(
    ctx,
    "the turn header shows “Tự động →” and the routing reason",
    /tự động/i.test(header.label) && header.title.includes(String.fromCharCode(10)),
    `${header.label.trim()} | ${header.title.split(String.fromCharCode(10)).join(" · ").slice(0, 200)}`,
  );
  await screenshot(ctx, "auto-turn");

  // The first turn ran while the classifier was cold (deterministic fallback,
  // model preloaded in the background); the next one should use it.
  const warmStarted = Date.now();
  const loaded = await waitFor(
    async () => {
      const response = await fetch("http://127.0.0.1:11434/api/ps").catch(() => null);
      if (!response?.ok) return null;
      const body = (await response.json()) as { models?: { name?: string; model?: string }[] };
      return body.models?.some((entry) => (entry.model ?? entry.name) === DECISION_MODEL) ? true : null;
    },
    90_000,
    `${DECISION_MODEL} loaded in the background`,
  ).catch(() => false);
  step(
    ctx,
    "the cold classifier is loaded in the background",
    loaded === true,
    loaded ? `${DECISION_MODEL} resident ${Date.now() - warmStarted} ms after the first turn` : "not loaded within 90 s",
  );
  const second = await runTurn(ctx, session, "Viết một hàm JavaScript đảo ngược chuỗi, chỉ trả về mã.");
  const warm = second.events.find((event) => event.type === "routing_decided");
  ctx.facts.routing_warm = warm?.payload ?? null;
  step(
    ctx,
    "a warm turn is routed by the Ollama classifier",
    second.state === "completed" && warm?.payload.source === "decision_model",
    warm
      ? `state ${second.state}; source ${warm.payload.source}, tier ${warm.payload.tier}, task ${warm.payload.task_type}, confidence ${warm.payload.confidence ?? "-"}, ${warm.payload.latency_ms} ms`
      : `state ${second.state}; no routing_decided event`,
  );
  await screenshot(ctx, "auto-warm");
}

async function wbWebSearch(ctx: Context): Promise<void> {
  // Exa first: the dev Gemini key currently fails (HTTP 400, owner action).
  const session = await start(ctx, {
    web_search: { backends: ["exa", "gemini_grounding"], max_results: 8 },
  });
  const turn = await runTurn(
    ctx,
    session,
    "Dùng công cụ web_search tìm ngày phát hành Tauri 2.13, rồi trả lời một câu tiếng Việt kèm nguồn.",
  );
  const toolCalls = turn.events.filter(
    (event) => event.type === "tool_call_started" || event.type === "item_started",
  );
  ctx.facts.calls = modelCalls(turn.events);
  ctx.facts.tool_events = toolCalls.length;
  step(ctx, "the turn completes", turn.state === "completed", `state ${turn.state}`);
  const citations = await app(ctx).cdp.evaluate<number>(
    `document.querySelectorAll('${PANEL} [data-testid="web-citation"]').length`,
  );
  const label = await app(ctx).cdp.exists(`${PANEL} [data-testid="web-search-untrusted-label"]`);
  const backend = (await app(ctx).cdp.exists(`${PANEL} [data-testid="web-search-backend"]`))
    ? (await app(ctx).cdp.text(`${PANEL} [data-testid="web-search-backend"]`)).trim()
    : "";
  ctx.facts.citations = citations;
  ctx.facts.backend = backend;
  step(ctx, "web_search ran and shows citations", citations > 0, `${citations} citations, backend ${backend || "?"}`);
  step(ctx, "the result is labelled untrusted", label, label ? "label shown" : "label missing");
  const answer = await lastAnswer(ctx);
  ctx.facts.answer = answer.slice(0, 300);
  await screenshot(ctx, "web-search");
}

async function wbBrowser(ctx: Context): Promise<void> {
  const session = await start(ctx, { browser: { enabled: true, max_steps: 40 } });
  const turn = await runTurn(
    ctx,
    session,
    "Dùng công cụ trình duyệt mở https://example.com rồi cho biết chính xác tiêu đề của trang.",
  );
  ctx.facts.calls = modelCalls(turn.events);
  ctx.facts.permissions_allowed = turn.allowed;
  const answer = await lastAnswer(ctx);
  ctx.facts.answer = answer.slice(0, 300);
  step(ctx, "the turn completes", turn.state === "completed", `state ${turn.state}; asks allowed ${turn.allowed}`);
  step(ctx, "the agent reports the page title", /example domain/i.test(answer), answer.trim().slice(0, 160) || "(no answer text)");
  await showSideView(app(ctx), "browser", '[data-testid="browser-side-view"]').catch(() => undefined);
  await sleep(1_000);
  const status = await rpcOk<Record<string, unknown>>(app(ctx), "browser/status").catch(
    (error) => ({ error: String(error) }),
  );
  ctx.facts.browser_status = status;
  const run = (await app(ctx).cdp.exists('[data-testid="browser-run-item"]'))
    ? (await app(ctx).cdp.text('[data-testid="browser-run-item"]')).trim()
    : "";
  step(ctx, "the Browser side view lists the run", /example\.com/i.test(run), run || "(no run listed)");
  await app(ctx).cdp.click('[data-testid="info-tab-browser"]');
  const title = await waitFor(
    async () => {
      if (!(await app(ctx).cdp.exists('[data-testid="browser-title"]'))) return null;
      const text = (await app(ctx).cdp.text('[data-testid="browser-title"]')).trim();
      return text.length > 0 ? text : null;
    },
    20_000,
    "the browser title in the info pane",
  ).catch(() => "");
  step(ctx, "the info pane Browser tab shows the page title", /example domain/i.test(title), title || "(no title shown)");
  await screenshot(ctx, "browser");
  await rpcOk(app(ctx), "browser/stop", {}).catch(() => undefined);
}

async function wbModels(ctx: Context): Promise<void> {
  await start(ctx);
  await app(ctx).cdp.click('[data-testid="activity-providers"]');
  await app(ctx).cdp.waitForSelector('[data-testid="ollama-section"]', 30_000);
  await app(ctx).cdp.waitForSelector('[data-testid="ollama-status"]', 30_000);
  await sleep(1_500);
  const status = (await app(ctx).cdp.text('[data-testid="ollama-status"]')).trim();
  const gpu = (await app(ctx).cdp.exists('[data-testid="ollama-gpu"]'))
    ? (await app(ctx).cdp.text('[data-testid="ollama-gpu"]')).trim()
    : "";
  step(ctx, "Ollama status and GPU are shown", gpu.length > 0, `${status.slice(0, 80)} | ${gpu.slice(0, 120)}`);

  const card = `[data-testid="provider-card"][data-provider-id=${JSON.stringify(ctx.model.provider_id)}]`;
  await app(ctx).cdp.waitForSelector(card, 30_000);
  const opened = await app(ctx).cdp.evaluate<boolean>(`(() => {
    const card = document.querySelector(${JSON.stringify(card)});
    const direct = card?.querySelector('[data-testid="test-key"]');
    if (direct instanceof HTMLButtonElement) { direct.click(); return true; }
    const menu = card?.querySelector('[data-testid="provider-menu"]');
    if (menu instanceof HTMLElement) { menu.click(); return true; }
    return false;
  })()`);
  if (opened && !(await app(ctx).cdp.exists(`${card} [data-testid="provider-test-result"]`))) {
    await app(ctx).cdp.evaluate(`(() => {
      const button = document.querySelector('[data-testid="test-key"]');
      if (button instanceof HTMLButtonElement) button.click();
      return true;
    })()`);
  }
  const result = await waitFor(
    async () => {
      if (!(await app(ctx).cdp.exists('[data-testid="provider-test-result"]'))) return null;
      const text = (await app(ctx).cdp.text('[data-testid="provider-test-result"]')).trim();
      return text.length > 0 && !/đang/i.test(text) ? text : null;
    },
    60_000,
    "provider test result",
  ).catch(() => "");
  ctx.facts.key_test = result;
  step(ctx, `“Kiểm tra khóa” for ${ctx.model.provider_id}`, /kết nối tốt/i.test(result), result || "(no result)");
  await screenshot(ctx, "models");
}

const SCENARIOS: { id: string; run: (ctx: Context) => Promise<void> }[] = [
  { id: "WB-M2-01", run: wbAuto },
  { id: "WB-M2-02", run: wbWebSearch },
  { id: "WB-M2-03", run: wbBrowser },
  { id: "WB-M2-04", run: wbModels },
];

async function main(): Promise<void> {
  const argv = Bun.argv.slice(2);
  const flag = (name: string) => {
    const index = argv.indexOf(name);
    return index >= 0 ? argv[index + 1] : undefined;
  };
  const outDir = resolve(flag("--out-dir") ?? "target/m2-evidence/wb-m2");
  const modelText = flag("--model") ?? "nvidia/minimaxai/minimax-m3.1-flash";
  const slash = modelText.indexOf("/");
  const model = { provider_id: modelText.slice(0, slash), model_id: modelText.slice(slash + 1) };
  const ids = argv.filter((arg) => arg.startsWith("WB-M2-"));
  const chosen = ids.length === 0 || argv.includes("all") ? SCENARIOS : SCENARIOS.filter((s) => ids.includes(s.id));
  mkdirSync(join(outDir, "screenshots"), { recursive: true });
  const summary: Record<string, string> = {};
  for (const scenario of chosen) {
    const ctx: Context = {
      id: scenario.id,
      outDir,
      profileRoot: join(outDir, "profile"),
      model,
      app: null,
      steps: [],
      facts: {},
      screenshots: [],
    };
    const started = Date.now();
    console.log(`== ${scenario.id}`);
    try {
      await scenario.run(ctx);
    } catch (error) {
      step(ctx, "scenario error", false, error instanceof Error ? error.message : String(error));
      await screenshot(ctx, "error").catch(() => undefined);
    } finally {
      if (ctx.app) await ctx.app.close().catch(() => undefined);
      ctx.app = null;
    }
    const status = ctx.steps.length > 0 && ctx.steps.every((entry) => entry.ok) ? "pass" : "fail";
    summary[scenario.id] = status;
    writeFileSync(
      join(outDir, `${scenario.id}.json`),
      `${JSON.stringify(
        {
          id: scenario.id,
          status,
          started: new Date(started).toISOString(),
          duration_ms: Date.now() - started,
          steps: ctx.steps,
          facts: ctx.facts,
          screenshots: ctx.screenshots,
        },
        null,
        2,
      )}\n`,
    );
  }
  console.log(JSON.stringify(summary, null, 2));
}

try {
  await main();
} finally {
  await stopViteServer();
}
