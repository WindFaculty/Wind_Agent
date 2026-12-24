/**
 * M2 UI measurement for NFR-M2-007 against the real desktop app (release
 * build, WebView2): the virtualised chat list scrolled end to end with 2,000
 * items.
 *
 * Usage:
 *   bun scripts/m2/measure-ui.ts scroll --out <out.json> [--turns 2000] [--keep]
 *
 * The profile is generated with `windagent-session-store/generate_profile`: one
 * session of `turns` turns (a user message and an answer each, so 2 x turns
 * chat items; the virtualiser renders one row per turn) in a workspace pointing at this repository. The script opens
 * the session from the Sessions view, loads every history page, then scrolls
 * the chat from top to bottom by a fixed step per animation frame and records
 * the gap between frames. First paint (the other half of NFR-M2-007) is the
 * M1 startup measurement, run unchanged on the M2 build:
 *   bun scripts/m1/measure.ts startup --out <out.json>
 *
 * Pass: mean frame rate >= 55 fps and p95 frame gap <= 20 ms while scrolling
 * (60 fps target with a small tolerance for the compositor), and every turn row
 * reachable in the list. The default 2,000 turns (4,000 items) is twice the
 * NFR size.
 */

import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { launch, repoRoot, type DesktopSession } from "../m1/cdp";
import { openRecentWorkspace, rpcOk, showSideView, sleep, waitFor } from "../m1/support";

interface Options {
  out: string;
  turns: number;
  keep: boolean;
  step: number;
}

function parseOptions(argv: string[]): Options {
  const [measure, ...rest] = argv;
  if (measure !== "scroll") throw new Error("usage: measure-ui.ts scroll --out <file> [--turns N] [--step PX] [--keep]");
  const options: Options = { out: "", turns: 2_000, keep: false, step: 120 };
  for (let index = 0; index < rest.length; index += 1) {
    const flag = rest[index];
    if (flag === "--out") options.out = resolve(rest[++index] ?? "");
    else if (flag === "--turns") options.turns = Number(rest[++index]);
    else if (flag === "--step") options.step = Number(rest[++index]);
    else if (flag === "--keep") options.keep = true;
    else throw new Error(`unknown flag ${flag}`);
  }
  if (!options.out) throw new Error("--out is required");
  return options;
}

function generateProfile(profileRoot: string, turns: number): string {
  // generate_profile writes five events per turn.
  const events = turns * 5;
  const child = Bun.spawnSync(
    [
      "cargo",
      "run",
      "-q",
      "-p",
      "windagent-session-store",
      "--example",
      "generate_profile",
      "--locked",
      "--",
      profileRoot,
      "1",
      String(events),
      repoRoot,
    ],
    { cwd: repoRoot, stdout: "pipe", stderr: "pipe" },
  );
  if (child.exitCode !== 0) throw new Error(`generate_profile failed: ${child.stderr.toString()}`);
  return child.stdout.toString().trim();
}

function percentile(sorted: number[], fraction: number): number {
  if (sorted.length === 0) return 0;
  const index = Math.min(sorted.length - 1, Math.max(0, Math.ceil(fraction * sorted.length) - 1));
  return sorted[index] ?? 0;
}

async function loadAllHistory(app: DesktopSession): Promise<number> {
  let pages = 0;
  for (;;) {
    const state = await app.cdp.evaluate<string>(`(() => {
      const button = document.querySelector('[data-testid="centre-tab-panel"]:not([hidden]) .chat-history-bar button.load-more');
      if (!(button instanceof HTMLButtonElement)) return "done";
      if (button.disabled) return "busy";
      button.click();
      return "clicked";
    })()`);
    if (state === "done") return pages;
    if (state === "clicked") pages += 1;
    await sleep(100);
    if (pages > 500) throw new Error("history did not finish loading");
  }
}

async function measureScroll(options: Options): Promise<void> {
  const started = Date.now();
  const profileRoot = mkdtempSync(join(tmpdir(), "windagent-m2-scroll-"));
  const generated = generateProfile(profileRoot, options.turns);
  const expectedRows = options.turns;

  let app: DesktopSession | null = null;
  try {
    app = await launch({ mode: "release", profileRoot });
    // A fresh profile has no index yet; the session list reads the index.
    await waitFor(
      async () => {
        const status = await rpcOk<{ index: { state: string } }>(app!, "host/status");
        return status.index.state === "ready";
      },
      120_000,
      "the session index",
    );
    await openRecentWorkspace(app);
    await showSideView(app, "sessions", '[data-testid="sessions-view"]');
    await app.cdp.waitForSelector('[data-testid="session-item"]', 30_000).catch(async (error) => {
      const text = await app!.cdp.evaluate<string>(
        `document.querySelector('[data-testid="sessions-view"]')?.innerText ?? "(no sessions view)"`,
      );
      throw new Error(`${error}; sessions view: ${text.slice(0, 400)}`);
    });
    await app.cdp.click('[data-testid="session-item"]');
    const scroller = '[data-testid="centre-tab-panel"]:not([hidden]) .chat-scroll';
    await app.cdp.waitForSelector(`${scroller} .chat-virtual-row`, 60_000);
    const loadStarted = Date.now();
    const pages = await loadAllHistory(app);
    const historyLoadMs = Date.now() - loadStarted;

    // Reach both ends and read the highest row index the virtualiser renders.
    const countRows = async (): Promise<number> =>
      app!.cdp.evaluate<number>(`(() => {
        const rows = document.querySelectorAll('${scroller} .chat-virtual-row[data-index]');
        let max = -1;
        for (const row of rows) max = Math.max(max, Number(row.getAttribute('data-index')));
        return max + 1;
      })()`);
    await app.cdp.evaluate(`(() => { const el = document.querySelector('${scroller}'); el.scrollTop = el.scrollHeight; return true; })()`);
    const rowsReachable = await waitFor(
      async () => {
        const count = await countRows();
        return count >= expectedRows ? count : null;
      },
      15_000,
      `${expectedRows} chat rows`,
    ).catch(async () => countRows());

    // Top, settle, then one rAF-driven pass to the bottom.
    await app.cdp.evaluate(`(() => { document.querySelector('${scroller}').scrollTop = 0; return true; })()`);
    await sleep(1_000);
    const run = await app.cdp.evaluate<{
      gaps: number[];
      duration: number;
      scrollHeight: number;
      frames: number;
    }>(
      `new Promise((done) => {
        const el = document.querySelector('${scroller}');
        const step = ${options.step};
        const gaps = [];
        let last = null;
        let first = null;
        const tick = (time) => {
          if (first === null) first = time;
          if (last !== null) gaps.push(time - last);
          last = time;
          const max = el.scrollHeight - el.clientHeight;
          if (el.scrollTop >= max - 1) {
            done({ gaps, duration: time - first, scrollHeight: el.scrollHeight, frames: gaps.length });
            return;
          }
          el.scrollTop = Math.min(max, el.scrollTop + step);
          requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
      })`,
      { timeoutMs: 600_000 },
    );
    const sorted = [...run.gaps].sort((a, b) => a - b);
    const meanFps = run.duration > 0 ? (run.frames * 1000) / run.duration : 0;
    const p95Gap = percentile(sorted, 0.95);
    const longFrames = run.gaps.filter((gap) => gap > 1000 / 60 * 1.5).length;
    const outDir = dirname(options.out);
    await app.cdp.screenshot(join(outDir, "scroll-end.png"));

    const pass = rowsReachable >= expectedRows && meanFps >= 55 && p95Gap <= 20;
    const report = {
      measure: "scroll",
      nfr: "NFR-M2-007",
      started: new Date(started).toISOString(),
      duration_ms: Date.now() - started,
      profile_root: profileRoot,
      generated: JSON.parse(generated),
      turns: options.turns,
      chat_items: options.turns * 2,
      expected_rows: expectedRows,
      rows_reachable: rowsReachable,
      history_pages_loaded: pages,
      history_load_ms: historyLoadMs,
      step_px: options.step,
      scroll_height_px: run.scrollHeight,
      frames: run.frames,
      scroll_duration_ms: Math.round(run.duration),
      mean_fps: Math.round(meanFps * 10) / 10,
      p50_gap_ms: Math.round(percentile(sorted, 0.5) * 10) / 10,
      p95_gap_ms: Math.round(p95Gap * 10) / 10,
      p99_gap_ms: Math.round(percentile(sorted, 0.99) * 10) / 10,
      max_gap_ms: Math.round((sorted[sorted.length - 1] ?? 0) * 10) / 10,
      frames_over_25ms: longFrames,
      pass,
    };
    mkdirSync(outDir, { recursive: true });
    writeFileSync(options.out, `${JSON.stringify(report, null, 2)}\n`);
    console.log(JSON.stringify(report, null, 2));
  } finally {
    if (app && !options.keep) await app.close();
  }
}

await measureScroll(parseOptions(Bun.argv.slice(2)));
