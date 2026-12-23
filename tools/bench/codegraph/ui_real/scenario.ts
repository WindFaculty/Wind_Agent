/**
 * CG9b scenario: the real code map UI against the real runtime-host in
 * headless Chrome through the loopback bridge.
 *
 * Usage:
 *   bun tools/bench/codegraph/ui_real/scenario.ts --host-bin <exe> \
 *     --workspace D:/code_ca_nhan/wa-wt/ci-base --label run-1
 */

import { cpSync, existsSync, mkdirSync, rmSync, appendFileSync, writeFileSync, renameSync, unlinkSync, mkdtempSync } from "node:fs";
import { join, resolve } from "node:path";
import { startBridge } from "./bridge.ts";
import { cpuSample, findChrome, launchChrome, parseArgs, summarizeDeltas, type Cdp, type ChromeSession } from "./lib.ts";

type Json = Record<string, unknown>;

interface Watch {
  before: number;
  at: number | null;
  snap: number | null;
}

function sleep(ms: number): Promise<void> {
  return Bun.sleep(ms);
}

/**
 * Snapshot number: the status bar will show it in a tooltip (`title`), not as
 * visible text. Fall back to visible text for the current pre-tooltip build.
 */
const READ_SNAPSHOT_JS = `(() => {
  for (const el of document.querySelectorAll('[title]')) {
    const m = /Snapshot\\s+(\\d+)/i.exec(el.getAttribute('title') || '');
    if (m) return Number(m[1]);
  }
  const text = document.querySelector('.cg-status')?.innerText || '';
  const m = /Snapshot\\s+(\\d+)/i.exec(text);
  return m ? Number(m[1]) : 0;
})()`;

async function fileListContains(cdp: Cdp, needle: string): Promise<boolean> {
  for (let pass = 0; pass < 3; pass += 1) {
    const found = await cdp.evaluate<boolean>(`(() => {
      const list = document.querySelector('.cg-list');
      if (!list) return false;
      const rows = [...list.querySelectorAll('[role="option"]')].map((r) => r.innerText || "");
      return rows.some((t) => t.includes(${JSON.stringify(needle)}));
    })()`);
    if (found) return true;
    await cdp.evaluate(`(() => {
      const list = document.querySelector('.cg-list');
      if (!list) return false;
      list.scrollTop = list.scrollTop + Math.max(200, Math.floor(list.clientHeight * 0.7));
      list.dispatchEvent(new Event('scroll', { bubbles: true }));
      list.dispatchEvent(new Event('scroll'));
      return true;
    })()`);
    await sleep(120);
  }
  return cdp.evaluate<boolean>(`(() => {
    const list = document.querySelector('.cg-list');
    if (!list) return false;
    return [...list.querySelectorAll('[role="option"]')].some((r) => (r.innerText || "").includes(${JSON.stringify(needle)}));
  })()`);
}

async function canvasChecksum(cdp: Cdp): Promise<number> {
  return cdp.evaluate<number>(`(() => {
    const c = document.querySelector('[data-testid="codegraph-canvas"]');
    if (!c || !c.width || !c.height) return 0;
    const ctx = c.getContext('2d');
    if (!ctx) return 0;
    let h = 0;
    for (let i = 0; i < 16; i += 1) for (let j = 0; j < 16; j += 1) {
      const d = ctx.getImageData(Math.floor(c.width * (i + 0.5) / 16), Math.floor(c.height * (j + 0.5) / 16), 1, 1).data;
      h = (h * 31 + d[0] * 3 + d[1] * 5 + d[2] * 7 + d[3]) | 0;
    }
    return h;
  })()`);
}

async function canvasReady(cdp: Cdp, timeoutMs = 40_000): Promise<void> {
  await cdp.waitFor(
    `(() => {
      const c = document.querySelector('[data-testid="codegraph-canvas"]');
      if (!c || !c.width || !c.height) return false;
      const ctx = c.getContext('2d');
      if (!ctx) return false;
      let n = 0; const seen = new Set();
      for (let i = 0; i < 12; i += 1) for (let j = 0; j < 12; j += 1) {
        const d = ctx.getImageData(Math.floor(c.width * (i + 0.5) / 12), Math.floor(c.height * (j + 0.5) / 12), 1, 1).data;
        if (d[3] > 0) { n += 1; seen.add(d[0] + ',' + d[1] + ',' + d[2] + ',' + d[3]); }
      }
      return n > 4 && seen.size > 1;
    })()`,
    timeoutMs,
    80,
    "map canvas painted",
  );
}

async function measureGesture(
  cdp: Cdp,
  kind: "zoom" | "pan",
  durationMs = 1000,
): Promise<Json> {
  const rect = await cdp.evaluate<{ x: number; y: number; width: number; height: number } | null>(`(() => {
    const c = document.querySelector('[data-testid="codegraph-canvas"]');
    if (!c) return null;
    const r = c.getBoundingClientRect();
    return { x: r.left, y: r.top, width: r.width, height: r.height };
  })()`);
  if (!rect) throw new Error("canvas missing for gesture");
  const cx = Math.round(rect.x + rect.width / 2);
  const cy = Math.round(rect.y + rect.height / 2);
  if (kind === "zoom") {
    // Every zoom sample starts from the fitted camera, so it always has room to change.
    await cdp.evaluate(`document.querySelector('[data-testid="codegraph-canvas"]').focus()`);
    await cdp.key("0", "Digit0", 48);
    await sleep(120);
  }
  const before = await canvasChecksum(cdp);
  await cdp.evaluate(`(() => {
    window.__frameDeltas = [];
    window.__frameStop = false;
    let last = 0;
    function tick(t) {
      if (last) window.__frameDeltas.push(t - last);
      last = t;
      if (!window.__frameStop) requestAnimationFrame(tick);
    }
    requestAnimationFrame(tick);
    return true;
  })()`);
  const started = Date.now();
  if (kind === "zoom") {
    while (Date.now() - started < durationMs) {
      await cdp.send("Input.dispatchMouseEvent", {
        type: "mouseWheel",
        x: cx,
        y: cy,
        deltaX: 0,
        deltaY: -80,
        modifiers: 0,
      });
      await sleep(40);
    }
  } else {
    await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: cx, y: cy });
    await cdp.send("Input.dispatchMouseEvent", {
      type: "mousePressed",
      x: cx,
      y: cy,
      button: "left",
      buttons: 1,
      clickCount: 1,
    });
    let step = 0;
    while (Date.now() - started < durationMs) {
      const dx = Math.round(Math.sin(step / 4) * Math.min(180, rect.width / 5));
      const dy = Math.round(Math.cos(step / 5) * Math.min(120, rect.height / 5));
      await cdp.send("Input.dispatchMouseEvent", {
        type: "mouseMoved",
        x: cx + dx,
        y: cy + dy,
        button: "left",
        buttons: 1,
      });
      step += 1;
      await sleep(30);
    }
    await cdp.send("Input.dispatchMouseEvent", {
      type: "mouseReleased",
      x: cx,
      y: cy,
      button: "left",
      buttons: 0,
      clickCount: 1,
    });
  }
  await cdp.evaluate(`(() => { window.__frameStop = true; return true; })()`);
  await sleep(60);
  const deltas = await cdp.evaluate<number[]>(`window.__frameDeltas || []`);
  const after = await canvasChecksum(cdp);
  return { ...summarizeDeltas(deltas), effective: before !== after };
}

if (import.meta.main) {
  const args = parseArgs(process.argv.slice(2));
  const repo = resolve(import.meta.dir, "..", "..", "..", "..");
  const hostBin = resolve(args["host-bin"] ?? join(repo, "target", "release", "windagent-runtime-host.exe"));
  const baseWorkspace = resolve(args.workspace ?? join(repo, "..", "ci-base"));
  const label = args.label ?? "run";
  const outRoot = resolve(args.out ?? "D:/data/agent-research/code-intel/out/ui-real");
  const shotDir = join(outRoot, label);
  mkdirSync(shotDir, { recursive: true });
  const tmpRoot = resolve("D:/data/agent-research/code-intel/tmp/ui-real");
  mkdirSync(tmpRoot, { recursive: true });
  const runDir = mkdtempSync(join(tmpRoot, "scenario-"));
  const profileRoot = join(runDir, "host-profile");
  mkdirSync(profileRoot, { recursive: true });

  const cpuStart = cpuSample();
  const bridge = await startBridge({
    hostBin,
    profileRoot,
    pickFolder: baseWorkspace,
    dist: join(repo, "apps", "desktop", "dist"),
    logFile: join(runDir, "host-stderr.log"),
  });
  const chrome: ChromeSession = await launchChrome(findChrome(), join(runDir, "chrome"));
  const cdp = chrome.cdp;
  const result: Json = {
    label,
    startedAt: new Date().toISOString(),
    hostPid: bridge.hostPid,
    chromePid: chrome.child.pid,
    bridgePort: bridge.port,
    cpuStart,
    steps: {},
    measurements: {},
    shots: {},
    errors: [],
  };
  const steps = result.steps as Json;
  const measurements = result.measurements as Json;
  const shots = result.shots as Record<string, string>;
  const errors = result.errors as string[];
  const shot = async (name: string): Promise<void> => {
    const path = join(shotDir, `${name}.png`);
    try {
      await cdp.screenshot(path);
      shots[name] = path;
    } catch (error) {
      errors.push(`screenshot ${name}: ${String(error)}`);
    }
  };

  let exitCode = 0;
  try {
    // ---- Open the app and workspace ----
    await cdp.send("Page.navigate", { url: bridge.url });
    await cdp.waitFor(
      `document.readyState === 'complete' && !!window.__TAURI_INTERNALS__ && !!document.querySelector('[data-testid="start-screen"]')`,
      25_000,
      100,
      "start screen",
    );
    const workspaceOpenAt = Date.now();
    await cdp.click('[data-testid="open-folder"]');
    await cdp.waitFor(`!!document.querySelector('[data-testid="app-shell"]')`, 20_000, 100, "app shell");
    const workspaceOpenMs = Date.now() - workspaceOpenAt;
    steps.open = { workspaceOpenMs };

    // workspace id for direct host probes
    const opened = (await bridge.rpc("workspace/open", { path: baseWorkspace })) as { workspace_id: string; root: string };
    const workspaceId = opened.workspace_id;

    // ---- 1. Open tab, status, first map image ----
    const gpuRenderer = await cdp.evaluate<string>(`(() => {
      try {
        const c = document.createElement('canvas');
        const gl = c.getContext('webgl');
        if (!gl) return 'no webgl';
        const ext = gl.getExtension('WEBGL_debug_renderer_info');
        return String(ext ? gl.getParameter(ext.UNMASKED_RENDERER_WEBGL) : gl.getParameter(gl.RENDERER));
      } catch (e) { return 'error: ' + String(e); }
    })()`);
    const firstImage = await cdp.evaluate<Json>(`(async () => {
      const t0 = performance.now();
      const btn = document.querySelector('[data-testid="activity-codegraph"]');
      if (!btn) return { error: 'activity-codegraph missing' };
      btn.click();
      const timeline = [];
      let lastStatus = null;
      let firstCanvas = null;
      const painted = () => {
        const c = document.querySelector('[data-testid="codegraph-canvas"]');
        if (!c || !c.width || !c.height) return false;
        const ctx = c.getContext('2d');
        if (!ctx) return false;
        let n = 0; const seen = new Set();
        for (let i = 0; i < 12; i += 1) for (let j = 0; j < 12; j += 1) {
          const d = ctx.getImageData(Math.floor(c.width * (i + 0.5) / 12), Math.floor(c.height * (j + 0.5) / 12), 1, 1).data;
          if (d[3] > 0) { n += 1; seen.add(d[0] + ',' + d[1] + ',' + d[2] + ',' + d[3]); }
        }
        return n > 4 && seen.size > 1;
      };
      return await new Promise((resolve) => {
        const timer = setInterval(() => {
          const now = performance.now();
          const status = (document.querySelector('.cg-status')?.innerText || '').replace(/\\s+/g, ' ').trim();
          if (status !== lastStatus) {
            timeline.push({ t: +(now - t0).toFixed(1), status });
            lastStatus = status;
          }
          const c = document.querySelector('[data-testid="codegraph-canvas"]');
          if (c && firstCanvas === null) firstCanvas = +(now - t0).toFixed(1);
          if (firstCanvas !== null && !!document.querySelector('.cg-list') && painted()) {
            clearInterval(timer);
            resolve({ firstImageMs: +(now - t0).toFixed(1), firstCanvasMs: firstCanvas, timeline, statusAtPaint: status });
          } else if (now - t0 > 90_000) {
            clearInterval(timer);
            resolve({ timeout: true, firstCanvasMs: firstCanvas, timeline, status });
          }
        }, 20);
      });
    })()`);
    measurements.firstImage = firstImage;
    measurements.gpuRenderer = gpuRenderer;
    await cdp.waitFor(
      `(document.querySelector('.cg-status')?.innerText || '').includes('Đã quét xong') && !!document.querySelector('[data-testid="codegraph-canvas"]')`,
      90_000,
      100,
      "codegraph ready",
    );
    await canvasReady(cdp);
    const statusReadyMs = Date.now() - workspaceOpenAt;
    measurements.workspaceOpenToReadyMs = statusReadyMs;
    const readyText = await cdp.text(".cg-status");
    const readySnapshot = await cdp.evaluate<number>(READ_SNAPSHOT_JS);
    steps.first = { statusReady: readyText, snapshot: readySnapshot };
    await shot("01-map-first");

    // ---- 1b. Frame timing while zooming and panning ----
    const gestures: Record<string, Json[]> = { zoom: [], pan: [] };
    for (const kind of ["zoom", "pan"] as const) {
      for (let i = 0; i < 3; i += 1) {
        gestures[kind]!.push(await measureGesture(cdp, kind, 1000));
        await sleep(150);
      }
    }
    measurements.frames = gestures;
    measurements.cpuDuringFrames = cpuSample();

    // ---- 2. Search, select, neighbors, open file at line ----
    let choice: { query: string; hit: { node: { file: string; symbol_id?: string; name: string; line: number }; kind?: string }; incoming: number; outgoing: number; line: number } | null = null;
    const queries = ["build", "resolve", "parse", "open", "run", "execute", "chat", "query", "load", "render"];
    for (const query of queries) {
      const found = (await bridge.rpc("codegraph/search", { workspace_id: workspaceId, query, limit: 30 })) as {
        hits: { node: { file: string; symbol_id?: string; name: string; line: number }; kind?: string }[];
      };
      for (const hit of found.hits) {
        if (!hit.node.symbol_id) continue;
        try {
          const inspected = (await bridge.rpc("codegraph/inspect", { workspace_id: workspaceId, target: hit.node.symbol_id })) as {
            incoming_total: number;
            outgoing_total: number;
            symbols: { is_test: boolean; start_line: number }[];
          };
          const sym = inspected.symbols[0];
          if (!sym || sym.is_test) continue;
          if (inspected.incoming_total > 0 && inspected.outgoing_total > 0) {
            choice = {
              query,
              hit,
              incoming: inspected.incoming_total,
              outgoing: inspected.outgoing_total,
              line: sym.start_line,
            };
            break;
          }
        } catch {
          // Skip targets the host rejects.
        }
      }
      if (choice) break;
    }
    if (!choice) throw new Error("no callable symbol found for UI search scenario");
    const topSearch = '.cg-top .cg-search input[type="search"]';
    await cdp.setInput(topSearch, choice.query);
    await cdp.waitFor(`document.querySelectorAll('.cg-hits ul li button').length > 0`, 10_000, 60, "search hits");
    const hitLocation = `${choice.hit.node.file}:${choice.hit.node.line}`;
    const hitClicked = await cdp.evaluate<boolean>(`(() => {
      const buttons = [...document.querySelectorAll('.cg-hits ul li button')];
      const btn = buttons.find((b) => (b.innerText || '').includes(${JSON.stringify(hitLocation)}) && (b.innerText || '').includes(${JSON.stringify(choice!.hit.node.name)}));
      if (!btn) return false;
      btn.click();
      return true;
    })()`);
    if (!hitClicked) throw new Error(`search hit not found in UI: ${hitLocation}`);
    await cdp.waitFor(
      `document.querySelector('.cg-detail h3')?.textContent === ${JSON.stringify(choice.hit.node.name)}`,
      10_000,
      60,
      "detail header after search pick",
    );
    await cdp.waitFor(`document.querySelectorAll('.cg-group .cg-edges li button').length > 0`, 10_000, 60, "edge list");
    const detailSymbols = await cdp.evaluate<string[]>(
      `[...document.querySelectorAll('.cg-detail section .cg-edges li button .cg-row-name')].map((e) => e.textContent || '')`,
    );
    await shot("02-search-detail");

    const firstEdge = await cdp.evaluate<{ text: string; name: string } | null>(`(() => {
      const btn = document.querySelector('.cg-group .cg-edges li button');
      if (!btn) return null;
      const info = { text: (btn.innerText || '').slice(0, 200), name: btn.querySelector('.cg-row-name')?.textContent || '' };
      btn.click();
      return info;
    })()`);
    if (!firstEdge) throw new Error("no neighbor edge button");
    await cdp.waitFor(
      `document.querySelector('.cg-detail h3')?.textContent === ${JSON.stringify(firstEdge.name)}`,
      10_000,
      60,
      "neighbor selected in detail",
    );
    const detailAfterNeighbor = await cdp.evaluate<{ name: string; path: string }>(`(() => ({
      name: document.querySelector('.cg-detail h3')?.textContent || '',
      path: document.querySelector('.cg-detail .cg-path')?.textContent || '',
    }))()`);
    await shot("02-neighbor");
    steps.search = {
      query: choice.query,
      target: hitLocation,
      symbol: choice.hit.node.name,
      incoming: choice.incoming,
      outgoing: choice.outgoing,
      detailSymbols: detailSymbols.length,
      neighbor: firstEdge.name,
      detailAfterNeighbor,
    };

    const pathMatch = /^(.*):(\d+)$/.exec(detailAfterNeighbor.path);
    if (!pathMatch) throw new Error(`cannot parse detail path: ${detailAfterNeighbor.path}`);
    const neighborFile = pathMatch[1]!;
    const neighborLine = Number(pathMatch[2]);
    await cdp.clickByText(".cg-detail header .cg-actions button", "Mở file");
    await cdp.waitFor(
      `(() => { const t = document.querySelector('[data-testid="centre-tab"].is-active[data-kind="file"]'); return !!t && t.dataset.ref === ${JSON.stringify(neighborFile)}; })()`,
      15_000,
      80,
      "editor tab opened for neighbor file",
    );
    await cdp.waitFor(`!!document.querySelector('.monaco-editor')`, 20_000, 100, "monaco editor");
    await sleep(400);
    const editorCheck = await cdp.evaluate<Json>(`(() => {
      const active = document.querySelector('.monaco-editor .active-line-number');
      const numbers = [...document.querySelectorAll('.monaco-editor .margin-view-overlays .line-numbers')].map((e) => ({ text: e.textContent, cls: e.className })).slice(0, 12);
      return {
        activeLine: active?.textContent ?? null,
        activeClassCandidates: [...document.querySelectorAll('.monaco-editor [class*="active-line"]')].slice(0, 5).map((e) => ({ tag: e.tagName, cls: e.className, text: e.textContent })),
        lineNumbers: numbers,
        tabs: [...document.querySelectorAll('[data-testid="centre-tab"]')].map((t) => ({ kind: t.dataset.kind, ref: t.dataset.ref, active: t.classList.contains('is-active') })),
      };
    })()`);
    await shot("02-open-file");
    steps.openFile = { file: neighborFile, line: neighborLine, editor: editorCheck };

    // ---- 3. Four modes ----
    // Re-select the callable target for flow/impact.
    await cdp.click('[data-testid="activity-codegraph"]');
    await cdp.waitFor(`!!document.querySelector('[data-testid="codegraph-view"]')`, 10_000, 60, "codegraph view");
    await cdp.click('[data-testid="codegraph-mode-map"]');
    await cdp.waitFor(`!!document.querySelector('.cg-top .cg-search input[type="search"]')`, 10_000, 60, "top search");
    await cdp.setInput(topSearch, choice.query);
    await cdp.waitFor(`document.querySelectorAll('.cg-hits ul li button').length > 0`, 10_000, 60, "search hits again");
    await cdp.evaluate(`(() => {
      const buttons = [...document.querySelectorAll('.cg-hits ul li button')];
      const btn = buttons.find((b) => (b.innerText || '').includes(${JSON.stringify(hitLocation)}) && (b.innerText || '').includes(${JSON.stringify(choice!.hit.node.name)}));
      btn?.click();
      return !!btn;
    })()`);
    await cdp.waitFor(`document.querySelector('.cg-detail h3')?.textContent === ${JSON.stringify(choice.hit.node.name)}`, 10_000, 60, "target selected again");

    await cdp.click('[data-testid="codegraph-mode-flow"]');
    await cdp.waitFor(`(document.querySelector('.cg-pane')?.innerText || '').length > 0`, 10_000, 60, "flow mode");
    const flowStarted = await cdp.evaluate<boolean>(`(() => {
      const btn = [...document.querySelectorAll('.cg-pane button')].find((b) => (b.innerText || '').includes('Bắt đầu từ'));
      if (!btn) return false;
      btn.click();
      return true;
    })()`);
    if (!flowStarted) throw new Error("flow start button missing");
    await cdp.waitFor(
      `document.querySelectorAll('.cg-step').length > 0 || (document.querySelector('.cg-pane')?.innerText || '').includes('không gọi hàm nào')`,
      20_000,
      80,
      "flow steps",
    );
    const flowSteps = await cdp.evaluate<string[]>(`[...document.querySelectorAll('.cg-step .cg-step-name')].map((e) => e.textContent || '')`);
    const flowText = await cdp.text(".cg-pane");
    await shot("03-flow");
    steps.flow = { start: `${choice.hit.node.file}:${choice.hit.node.line}`, steps: flowSteps.slice(0, 12), count: flowSteps.length, text: flowText.slice(0, 300) };

    await cdp.click('[data-testid="codegraph-mode-runtime"]');
    await cdp.waitFor(`(document.querySelector('.cg-pane')?.innerText || '').includes('Ghi trace')`, 10_000, 60, "runtime mode");
    await sleep(400);
    const runtimeCheck = await cdp.evaluate<Json>(`(() => {
      const label = [...document.querySelectorAll('.cg-pane label')].find((l) => (l.innerText || '').includes('Ghi trace'));
      const input = label?.querySelector('input[type="checkbox"]');
      return {
        checked: input ? input.checked : null,
        text: (document.querySelector('.cg-pane')?.innerText || '').slice(0, 400),
        status: (document.querySelector('.cg-status')?.innerText || '').replace(/\\s+/g, ' ').trim(),
      };
    })()`);
    await shot("03-runtime");
    steps.runtime = runtimeCheck;

    await cdp.click('[data-testid="codegraph-mode-impact"]');
    await cdp.waitFor(`!!document.querySelector('.cg-pane')`, 10_000, 60, "impact mode");
    const impactFromSelection = await cdp.evaluate<boolean>(`(() => {
      const btn = [...document.querySelectorAll('.cg-pane button')].find((b) => (b.innerText || '').includes('Từ mục đang chọn'));
      if (!btn) return false;
      btn.click();
      return true;
    })()`);
    if (impactFromSelection) {
      await cdp.waitFor(
        `(document.querySelector('.cg-pane')?.innerText || '').includes('Đã sửa') || (document.querySelector('.cg-pane')?.innerText || '').includes('Không có')`,
        20_000,
        80,
        "impact result",
      );
    }
    const impactText = await cdp.text(".cg-pane");
    await shot("03-impact");
    steps.impact = { fromSelection: impactFromSelection, text: impactText.slice(0, 500) };

    // ---- 5. Keyboard, filters, analyze confirm, Xem thêm ----
    await cdp.click('[data-testid="codegraph-mode-map"]');
    await cdp.waitFor(`!!document.querySelector('[data-testid="codegraph-canvas"]')`, 10_000, 80, "map mode canvas");
    await sleep(300);
    await cdp.evaluate(`document.querySelector('[data-testid="codegraph-canvas"]').focus()`);
    await cdp.key("ArrowDown", "ArrowDown", 40);
    await cdp.waitFor(`!!document.querySelector('.cg-detail h3')`, 10_000, 60, "keyboard selects a file");
    const key1 = await cdp.text(".cg-detail .cg-path");
    await cdp.key("ArrowDown", "ArrowDown", 40);
    await sleep(200);
    const key2 = await cdp.text(".cg-detail .cg-path");
    await cdp.key("PageDown", "PageDown", 34);
    await sleep(150);
    const keyPage = await cdp.text(".cg-canvasbar");
    await cdp.key("Escape", "Escape", 27);
    await cdp.waitFor(`(document.querySelector('.cg-detail')?.innerText || '').includes('Chọn một file hoặc symbol')`, 10_000, 60, "escape clears selection");
    await shot("05-keyboard");
    steps.keyboard = { first: key1, second: key2, changed: key1 !== key2, pageDown: keyPage, escapeCleared: true };

    const mapForFilters = (await bridge.rpc("codegraph/map", { workspace_id: workspaceId, include_tests: false })) as {
      files: { path: string }[];
      links: unknown[];
    };
    const initialListLabel = await cdp.evaluate<string>(`document.querySelector('.cg-list')?.getAttribute('aria-label') || ''`);
    await cdp.click(".cg-filters summary");
    const toggleFilter = async (fieldset: string, label: string): Promise<boolean> =>
      cdp.evaluate<boolean>(`(() => {
        const sets = [...document.querySelectorAll('.cg-filters fieldset')];
        const fs = ${JSON.stringify(fieldset)} ? sets.find((s) => (s.querySelector('legend')?.innerText || '').includes(${JSON.stringify(fieldset)})) : null;
        const labels = [...(fs || document.querySelector('.cg-filters')).querySelectorAll('label')];
        const label = labels.find((l) => (l.innerText || '').trim() === ${JSON.stringify(label)});
        const input = label?.querySelector('input[type="checkbox"]');
        if (!input) return false;
        input.click();
        return true;
      })()`);
    if (!(await toggleFilter("", "Hiện test"))) throw new Error("show tests checkbox missing");
    await sleep(400);
    await cdp.waitFor(`document.querySelector('.cg-list')?.getAttribute('aria-label') !== ${JSON.stringify(initialListLabel)}`, 15_000, 80, "map reload after show tests");
    const testsLabel = await cdp.evaluate<string>(`document.querySelector('.cg-list')?.getAttribute('aria-label') || ''`);
    if (!(await toggleFilter("", "Hiện test"))) throw new Error("show tests checkbox missing (restore)");
    await cdp.waitFor(`document.querySelector('.cg-list')?.getAttribute('aria-label') === ${JSON.stringify(initialListLabel)}`, 15_000, 80, "map restored without tests");
    const boundaryBackend = await toggleFilter("Ranh giới", "backend");
    if (!boundaryBackend) throw new Error("backend boundary checkbox missing");
    await sleep(300);
    await cdp.waitFor(`document.querySelector('.cg-list')?.getAttribute('aria-label') !== ${JSON.stringify(initialListLabel)}`, 10_000, 80, "map filters backend");
    const backendLabel = await cdp.evaluate<string>(`document.querySelector('.cg-list')?.getAttribute('aria-label') || ''`);
    await toggleFilter("Ranh giới", "backend");
    await cdp.waitFor(`document.querySelector('.cg-list')?.getAttribute('aria-label') === ${JSON.stringify(initialListLabel)}`, 10_000, 80, "map restored boundaries");
    await shot("05-filters");
    steps.filters = {
      initial: initialListLabel,
      withTests: testsLabel,
      withoutBackend: backendLabel,
      restored: await cdp.evaluate<string>(`document.querySelector('.cg-list')?.getAttribute('aria-label') || ''`),
      mapFiles: mapForFilters.files.length,
    };

    const analyzeOpened = await cdp.evaluate<boolean>(`(() => {
      const btn = [...document.querySelectorAll('.cg-top button')].find((b) => (b.innerText || '').includes('Phân tích kiểu Rust'));
      if (!btn) return false;
      btn.click();
      return true;
    })()`);
    if (!analyzeOpened) throw new Error("analyze button missing");
    await cdp.waitFor(`!!document.querySelector('[role="alertdialog"]')`, 5_000, 50, "analyze dialog");
    const dialogText = await cdp.evaluate<string>(`document.querySelector('[role="alertdialog"]')?.innerText || ''`);
    await shot("05-confirm");
    await cdp.clickByText('[role="alertdialog"] button', "Huỷ");
    await cdp.waitFor(`!document.querySelector('[role="alertdialog"]')`, 5_000, 50, "analyze dialog closed");
    const semanticCalls = bridge.rpcLog.filter((r) => r.method === "codegraph/semantic_refresh").length;
    steps.analyzeDialog = { text: dialogText, semanticCalls };

    // Xem thêm: pick the file with the most edges (no tests, same as UI filter) and select it in FileList.
    const fullMap = (await bridge.rpc("codegraph/map", { workspace_id: workspaceId, include_tests: false })) as {
      files: { path: string }[];
      links: { from: number; to: number; resolved: number; ambiguous: number }[];
    };
    const degree = new Array<number>(fullMap.files.length).fill(0);
    for (const link of fullMap.links) {
      const w = link.resolved + link.ambiguous;
      degree[link.from] = (degree[link.from] ?? 0) + w;
      degree[link.to] = (degree[link.to] ?? 0) + w;
    }
    const bestIndex = degree.reduce((best, value, index) => (value > degree[best]! ? index : best), 0);
    const hotFile = fullMap.files[bestIndex]!;
    const hotInspect = (await bridge.rpc("codegraph/inspect", { workspace_id: workspaceId, target: hotFile.path })) as {
      incoming_total: number;
      outgoing_total: number;
    };
    await cdp.evaluate(`(() => {
      const list = document.querySelector('.cg-list');
      if (!list) return false;
      list.scrollTop = Math.max(0, ${bestIndex} * 36 - 120);
      list.dispatchEvent(new Event('scroll'));
      return true;
    })()`);
    await cdp.waitFor(`!!document.getElementById('cg-file-${bestIndex}')`, 10_000, 80, "hot file row rendered");
    await cdp.click(`#cg-file-${bestIndex}`);
    await cdp.waitFor(`document.querySelector('.cg-detail .cg-path')?.textContent?.startsWith(${JSON.stringify(hotFile.path)})`, 10_000, 80, "hot file selected");
    await cdp.waitFor(`(document.querySelector('.cg-detail')?.innerText || '').includes('Xem thêm')`, 10_000, 80, "Xem thêm button");
    const moreBefore = await cdp.evaluate<Json>(`(() => ({
      text: [...document.querySelectorAll('.cg-detail p.muted')].map((p) => p.innerText).filter((t) => t.includes('Hiện')),
      edges: document.querySelectorAll('.cg-detail .cg-edges li').length,
    }))()`);
    await cdp.clickByText(".cg-detail button", "Xem thêm");
    await cdp.waitFor(
      `(() => {
        const text = [...document.querySelectorAll('.cg-detail p.muted')].map((p) => p.innerText).filter((t) => t.includes('Hiện')).join('|');
        const before = ${JSON.stringify((moreBefore as { text: string[] }).text.join("|"))};
        return text !== before;
      })()`,
      15_000,
      100,
      "Xem thêm loaded more",
    );
    const moreAfter = await cdp.evaluate<Json>(`(() => ({
      text: [...document.querySelectorAll('.cg-detail p.muted')].map((p) => p.innerText).filter((t) => t.includes('Hiện')),
      edges: document.querySelectorAll('.cg-detail .cg-edges li').length,
    }))()`);
    await shot("05-more");
    steps.more = { file: hotFile.path, incoming: hotInspect.incoming_total, outgoing: hotInspect.outgoing_total, before: moreBefore, after: moreAfter };

    // ---- 4. Temp copy: modify, create, rename, delete outside the app ----
    const tempWorkspace = join(runDir, "workspace-copy");
    const srcSubset = join(baseWorkspace, "crates", "gateway", "src", "translate");
    const dstSubset = join(tempWorkspace, "crates", "gateway", "src", "translate");
    mkdirSync(join(tempWorkspace, "crates", "gateway", "src"), { recursive: true });
    cpSync(srcSubset, dstSubset, { recursive: true });
    await cdp.evaluate(`(() => { window.__WINDAGENT_BRIDGE__.pickFolder = ${JSON.stringify(tempWorkspace)}; return true; })()`);
    await cdp.click('[data-testid="activity-explorer"]');
    await cdp.waitFor(`!!document.querySelector('[data-testid="open-workspace"]')`, 10_000, 80, "open-workspace button");
    await cdp.click('[data-testid="open-workspace"]');
    let tempEntry: { workspace_id: string; root: string; is_open: boolean } | undefined;
    const openDeadline = Date.now() + 15_000;
    while (!tempEntry && Date.now() < openDeadline) {
      await sleep(150);
      try {
        const listed = (await bridge.rpc("workspace/list", {})) as { workspaces: { workspace_id: string; root: string; is_open: boolean }[] };
        tempEntry = listed.workspaces.find((w) => resolve(w.root).toLowerCase() === resolve(tempWorkspace).toLowerCase());
      } catch {
        // Host busy opening.
      }
    }
    if (!tempEntry) throw new Error("temp workspace not opened");
    const tempId = tempEntry.workspace_id;
    await sleep(400);
    await cdp.click('[data-testid="activity-codegraph"]');
    await cdp.waitFor(`!!document.querySelector('[data-testid="codegraph-view"]')`, 10_000, 80, "temp codegraph view");
    await cdp.waitFor(
      `(document.querySelector('.cg-status')?.innerText || '').includes('Đã quét xong') && !!document.querySelector('[data-testid="codegraph-canvas"]')`,
      60_000,
      100,
      "temp workspace indexed",
    );
    await canvasReady(cdp);
    await sleep(500);
    const tempReadyText = await cdp.text(".cg-status");
    steps.tempWorkspace = { id: tempId, root: tempWorkspace, status: tempReadyText };
    await shot("04-workspace-copy");

    const statusSnapshot = async (): Promise<number> => cdp.evaluate<number>(READ_SNAPSHOT_JS);
    const runOp = async (
      name: string,
      beforeSnap: number,
      action: () => void,
      verify: () => Promise<Json>,
    ): Promise<Json> => {
      await cdp.evaluate(`(() => {
        window.__snapWatch = { before: ${beforeSnap}, at: null, snap: null };
        const started = Date.now();
        const timer = setInterval(() => {
          const snap = ${READ_SNAPSHOT_JS};
          if (snap > ${beforeSnap}) {
            window.__snapWatch = { before: ${beforeSnap}, at: Date.now(), snap };
            clearInterval(timer);
          }
          if (Date.now() - started > 25_000) clearInterval(timer);
        }, 5);
        return true;
      })()`);
      const t0 = Date.now();
      action();
      const watch = await cdp.waitFor<Watch>(`window.__snapWatch && window.__snapWatch.at ? window.__snapWatch : null`, 25_000, 15, `${name} snapshot`);
      const snapshotLatencyMs = (watch.at ?? Date.now()) - t0;
      // Wait for the triggered map reload to finish on the bridge, if any.
      let mapAfter: { startedMs: number; durationMs: number } | null = null;
      const mapDeadline = Date.now() + 8_000;
      while (Date.now() < mapDeadline) {
        const entry = [...bridge.rpcLog].reverse().find((r) => r.method === "codegraph/map" && r.startedMs >= t0 - 5 && r.ok);
        if (entry) {
          mapAfter = entry;
          break;
        }
        await sleep(30);
      }
      const mapRpcMs = mapAfter ? mapAfter.startedMs + mapAfter.durationMs - t0 : null;
      if (mapAfter) await sleep(120);
      const verified = await verify();
      return {
        snapshotLatencyMs,
        uiSnapshot: watch.snap,
        mapRpcDoneMs: mapRpcMs,
        verified,
      };
    };

    const modifiedFile = join(dstSubset, "chat.rs");
    const modifyBefore = await statusSnapshot();
    const modify = await runOp(
      "modify",
      modifyBefore,
      () => appendFileSync(modifiedFile, "\n/// Probe symbol added by the CG9b UI scenario.\npub fn ui_real_probe_symbol() {}\n", "utf8"),
      async () => {
        // UI search sees the new symbol from the host's current graph.
        await cdp.setInput(topSearch, "ui_real_probe_symbol");
        await cdp.waitFor(`document.querySelectorAll('.cg-hits ul li button').length > 0`, 10_000, 80, "probe symbol in UI search");
        const hit = await cdp.evaluate<string>(`document.querySelector('.cg-hits ul li button')?.innerText || ''`);
        const listHas = await fileListContains(cdp, "chat.rs");
        await cdp.setInput(topSearch, "");
        return { searchHit: hit, fileListed: listHas };
      },
    );
    await shot("04-modify");

    const createdFile = join(dstSubset, "ui_real_created.rs");
    const createBefore = await statusSnapshot();
    const create = await runOp(
      "create",
      createBefore,
      () => writeFileSync(createdFile, "pub fn ui_real_created_symbol() {}\n", "utf8"),
      async () => ({ fileListed: await fileListContains(cdp, "ui_real_created.rs") }),
    );
    await shot("04-create");

    const renamedFile = join(dstSubset, "ui_real_renamed.rs");
    const renameBefore = await statusSnapshot();
    const rename = await runOp(
      "rename",
      renameBefore,
      () => renameSync(createdFile, renamedFile),
      async () => ({
        renamedListed: await fileListContains(cdp, "ui_real_renamed.rs"),
        oldListed: await fileListContains(cdp, "ui_real_created.rs"),
      }),
    );
    await shot("04-rename");

    const deleteBefore = await statusSnapshot();
    const remove = await runOp(
      "delete",
      deleteBefore,
      () => unlinkSync(renamedFile),
      async () => ({
        renamedListed: await fileListContains(cdp, "ui_real_renamed.rs"),
        oldListed: await fileListContains(cdp, "ui_real_created.rs"),
      }),
    );
    await shot("04-delete");
    steps.watch = { modify, create, rename, delete: remove };

    await shot("06-final");
  } catch (error) {
    exitCode = 1;
    errors.push(`scenario: ${error instanceof Error ? error.stack ?? error.message : String(error)}`);
    try {
      await shot("99-failure");
    } catch {
      // No page.
    }
  } finally {
    result.consoleErrors = cdp.consoleErrors;
    result.exceptions = cdp.exceptions;
    result.consoleAll = cdp.consoleAll.slice(0, 50);
    result.cpuEnd = cpuSample();
    result.rpcCount = bridge.rpcLog.length;
    result.rpcErrors = bridge.rpcLog.filter((r) => !r.ok).slice(0, 20);
    result.finishedAt = new Date().toISOString();
    try {
      await Bun.write(join(shotDir, "result.json"), JSON.stringify(result, null, 2));
    } catch {
      // Continue cleanup.
    }
    try {
      if (existsSync(join(runDir, "host-stderr.log"))) {
        await Bun.write(join(shotDir, "host-stderr.log"), await Bun.file(join(runDir, "host-stderr.log")).text());
      }
    } catch {
      // Ignore.
    }
    try {
      await cdp.send("Browser.close", {}, 3_000);
    } catch {
      // Fall back to pid kill.
    }
    try {
      chrome.child.kill();
    } catch {
      // Gone.
    }
    await Promise.race([chrome.child.exited, sleep(1500)]);
    try {
      if (process.platform === "win32") {
        Bun.spawnSync(["taskkill", "/PID", String(chrome.child.pid), "/T", "/F"], { stdout: "ignore", stderr: "ignore" });
      }
    } catch {
      // Already gone.
    }
    await bridge.close();
    await sleep(500);
    if (!args.keep) {
      for (let attempt = 0; attempt < 12; attempt += 1) {
        try {
          rmSync(runDir, { recursive: true, force: true });
          if (!existsSync(runDir)) break;
        } catch {
          // Chrome or host still holds a file; retry shortly.
        }
        await sleep(250);
      }
      if (existsSync(runDir)) result.cleanupLeft = runDir;
    }
  }
  if (cdp.consoleErrors.length > 0 || cdp.exceptions.length > 0) exitCode = 1;
  console.log(JSON.stringify({ ok: exitCode === 0, label, out: join(shotDir, "result.json"), errors: (result.errors as string[]).slice(0, 5), consoleErrors: cdp.consoleErrors.length, exceptions: cdp.exceptions.length }));
  process.exit(exitCode);
}
