/**
 * CG11 "before" screenshots of the code map on several read-only repositories.
 *
 * Usage:
 *   bun tools/bench/codegraph/ui_real/shots.ts \
 *     --workspace D:/code_ca_nhan/wa-wt/ci-base \
 *     --workspace D:/data/agent-research/repos/gemini-cli \
 *     --workspace D:/data/agent-research/repos/goose \
 *     --size 1422x804,1920x1080 --theme light,dark \
 *     --out D:/data/agent-research/code-intel/out/ui-map/before
 *
 * States per (workspace, size, theme):
 *   overview         whole map fitted, nothing selected
 *   zoom-folder      camera fitted into the folder holding the most files
 *   select-file      an ordinary (median-edge) non-test file selected
 *   select-hub       the file with the most edges selected
 */

import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { layoutGraph, type GraphLayout } from "../../../../apps/desktop/src/features/codegraph/layout.ts";
import { startBridge } from "./bridge.ts";
import { findChrome, launchChrome, type Cdp, type ChromeSession } from "./lib.ts";

type Json = Record<string, unknown>;

interface MapFile {
  path: string;
  boundary: string;
  symbols: number;
  lines: number;
}

interface MapLink {
  from: number;
  to: number;
  kind: string;
  resolved: number;
  ambiguous: number;
}

function sleep(ms: number): Promise<void> {
  return Bun.sleep(ms);
}

function multiArg(argv: string[], key: string): string[] {
  const out: string[] = [];
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] !== `--${key}`) continue;
    const value = argv[i + 1];
    if (!value || value.startsWith("--")) continue;
    i += 1;
    for (const part of value.split(",")) {
      const trimmed = part.trim();
      if (trimmed) out.push(trimmed);
    }
  }
  return out;
}

function singleArg(argv: string[], key: string): string | undefined {
  const values = multiArg(argv, key);
  return values.length ? values[values.length - 1] : undefined;
}

function pngSize(bytes: Uint8Array): { width: number; height: number } {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return { width: view.getUint32(16, false), height: view.getUint32(20, false) };
}

function clamp(value: number, low: number, high: number): number {
  return Math.min(high, Math.max(low, value));
}

function fitK(box: { w: number; h: number }, width: number, height: number): number {
  return clamp(Math.min(width / (box.w + 40), height / (box.h + 40)), 0.04, 2.5);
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
      return n > 4 && seen.size > 1 && !!document.querySelector('.cg-list');
    })()`,
    timeoutMs,
    100,
    "map canvas painted",
  );
}

async function openMap(cdp: Cdp, url: string, alreadyOpened: boolean, workspace: string): Promise<boolean> {
  await cdp.send("Page.navigate", { url });
  await cdp.waitFor(
    `document.readyState === 'complete' && !!window.__TAURI_INTERNALS__ && (!!document.querySelector('[data-testid="start-screen"]') || !!document.querySelector('[data-testid="app-shell"]'))`,
    30_000,
    100,
    "app ready",
  );
  let openedNow = alreadyOpened;
  if (await cdp.exists('[data-testid="start-screen"]')) {
    await cdp.evaluate(`(() => { window.__WINDAGENT_BRIDGE__.pickFolder = ${JSON.stringify(workspace)}; return true; })()`);
    await cdp.click('[data-testid="open-folder"]');
    await cdp.waitFor(`!!document.querySelector('[data-testid="app-shell"]')`, 25_000, 100, "app shell");
    openedNow = true;
  }
  await cdp.waitFor(`!!document.querySelector('[data-testid="activity-codegraph"]')`, 15_000, 100, "activity bar");
  await cdp.click('[data-testid="activity-codegraph"]');
  await cdp.waitFor(`!!document.querySelector('[data-testid="codegraph-view"]')`, 15_000, 100, "codegraph view");
  await cdp.waitFor(
    `(document.querySelector('.cg-status')?.innerText || '').includes('Đã quét xong')`,
    180_000,
    150,
    "codegraph indexed",
  );
  await canvasReady(cdp, 60_000);
  return openedNow;
}

async function fitAll(cdp: Cdp): Promise<void> {
  await cdp.evaluate(`document.querySelector('[data-testid="codegraph-canvas"]').focus()`);
  await cdp.key("0", "Digit0", 48);
  await sleep(220);
}

async function shot(cdp: Cdp, path: string, expected: { width: number; height: number }): Promise<Json> {
  const data = await cdp.send("Page.captureScreenshot", { format: "png" });
  const bytes = Buffer.from(String(data.data), "base64");
  await Bun.write(path, bytes);
  const size = pngSize(bytes);
  if (size.width !== expected.width || size.height !== expected.height) {
    throw new Error(`screenshot ${path} is ${size.width}x${size.height}, expected ${expected.width}x${expected.height}`);
  }
  return { path, bytes: bytes.length, width: size.width, height: size.height };
}

async function drag(cdp: Cdp, fromX: number, fromY: number, toX: number, toY: number): Promise<void> {
  await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: fromX, y: fromY });
  await cdp.send("Input.dispatchMouseEvent", {
    type: "mousePressed",
    x: fromX,
    y: fromY,
    button: "left",
    buttons: 1,
    clickCount: 1,
  });
  const steps = 10;
  for (let i = 1; i <= steps; i += 1) {
    await cdp.send("Input.dispatchMouseEvent", {
      type: "mouseMoved",
      x: fromX + ((toX - fromX) * i) / steps,
      y: fromY + ((toY - fromY) * i) / steps,
      button: "left",
      buttons: 1,
    });
    await sleep(15);
  }
  await cdp.send("Input.dispatchMouseEvent", {
    type: "mouseReleased",
    x: toX,
    y: toY,
    button: "left",
    buttons: 0,
    clickCount: 1,
  });
  await sleep(160);
}

async function selectFileRow(cdp: Cdp, index: number, path: string): Promise<void> {
  await cdp.evaluate(`(() => {
    const list = document.querySelector('.cg-list');
    if (!list) return false;
    list.scrollTop = Math.max(0, ${index} * 36 - 90);
    list.dispatchEvent(new Event('scroll'));
    return true;
  })()`);
  await cdp.waitFor(`!!document.getElementById('cg-file-${index}')`, 15_000, 80, `file row ${index}`);
  await cdp.click(`#cg-file-${index}`);
  await cdp.waitFor(
    `(document.querySelector('.cg-detail .cg-path')?.textContent || '').startsWith(${JSON.stringify(path + ":")})`,
    15_000,
    80,
    `detail panel for ${path}`,
  );
  await sleep(450);
}

function analyzeMap(map: { files: MapFile[]; links: MapLink[] }, aspect?: number): {
  layout: GraphLayout;
  folder: { index: number; path: string; files: number; box: { x: number; y: number; w: number; h: number } } | null;
  ordinary: { index: number; path: string; degree: number };
  hot: { index: number; path: string; degree: number };
} {
  // Newer layoutGraph takes the canvas aspect; the older one ignores the extra argument.
  const layout = (layoutGraph as unknown as (
    files: readonly { path: string; boundary: string }[],
    aspect?: number,
  ) => GraphLayout)(map.files.map((f) => ({ path: f.path, boundary: f.boundary })), aspect);
  const degrees = new Array<number>(map.files.length).fill(0);
  for (const link of map.links) {
    const weight = link.resolved + link.ambiguous;
    if (degrees[link.from] !== undefined) degrees[link.from] = (degrees[link.from] ?? 0) + weight;
    if (degrees[link.to] !== undefined) degrees[link.to] = (degrees[link.to] ?? 0) + weight;
  }
  const frameFiles = new Array<number>(layout.frames.length).fill(0);
  for (const file of layout.files) {
    let frame = file.frame;
    while (frame >= 0) {
      frameFiles[frame] = (frameFiles[frame] ?? 0) + 1;
      frame = layout.frames[frame]?.parent ?? -1;
    }
  }
  let folder: { index: number; path: string; files: number; box: { x: number; y: number; w: number; h: number } } | null = null;
  for (let i = 0; i < layout.frames.length; i += 1) {
    const frame = layout.frames[i]!;
    if (frame.parent < 0) continue;
    const files = frameFiles[i] ?? 0;
    const area = frame.w * frame.h;
    const bestArea = folder ? folder.box.w * folder.box.h : -1;
    if (!folder || files > folder.files || (files === folder.files && area > bestArea)) {
      folder = { index: i, path: frame.path, files, box: { x: frame.x, y: frame.y, w: frame.w, h: frame.h } };
    }
  }
  let hotIndex = 0;
  for (let i = 1; i < map.files.length; i += 1) {
    if ((degrees[i] ?? 0) > (degrees[hotIndex] ?? 0)) hotIndex = i;
  }
  const candidates: number[] = [];
  for (let i = 0; i < map.files.length; i += 1) {
    const file = map.files[i]!;
    if (file.boundary === "test") continue;
    if ((degrees[i] ?? 0) > 0) candidates.push(i);
  }
  if (candidates.length === 0) {
    for (let i = 0; i < map.files.length; i += 1) if (map.files[i]!.boundary !== "test") candidates.push(i);
  }
  if (candidates.length === 0) candidates.push(0);
  candidates.sort((a, b) => (degrees[a] ?? 0) - (degrees[b] ?? 0) || map.files[a]!.path.localeCompare(map.files[b]!.path));
  const ordinaryIndex = candidates[Math.floor(candidates.length / 2)] ?? 0;
  return {
    layout,
    folder,
    ordinary: { index: ordinaryIndex, path: map.files[ordinaryIndex]!.path, degree: degrees[ordinaryIndex] ?? 0 },
    hot: { index: hotIndex, path: map.files[hotIndex]!.path, degree: degrees[hotIndex] ?? 0 },
  };
}

const argv = process.argv.slice(2);
const workspaces = multiArg(argv, "workspace");
if (workspaces.length === 0) {
  console.error("usage: shots.ts --workspace <dir> [--workspace <dir>] --size 1422x804,1920x1080 --theme light,dark [--out <dir>] [--host-bin <exe>]");
  process.exit(2);
}
const sizes = (multiArg(argv, "size").length ? multiArg(argv, "size") : ["1422x804", "1920x1080"]).map((value) => {
  const match = /^(\d+)x(\d+)$/.exec(value);
  if (!match) throw new Error(`bad --size ${value}`);
  return { label: value, width: Number(match[1]), height: Number(match[2]) };
});
const themes = multiArg(argv, "theme").length ? multiArg(argv, "theme") : ["light", "dark"];
for (const theme of themes) {
  if (theme !== "light" && theme !== "dark") throw new Error(`bad --theme ${theme} (expected light or dark)`);
}
const repoRoot = resolve(import.meta.dir, "..", "..", "..", "..");
const hostBin = resolve(singleArg(argv, "host-bin") ?? join(repoRoot, "target", "release", "windagent-runtime-host.exe"));
const dist = resolve(singleArg(argv, "dist") ?? join(repoRoot, "apps", "desktop", "dist"));
const outRoot = resolve(singleArg(argv, "out") ?? "D:/data/agent-research/code-intel/out/ui-map/before");
mkdirSync(outRoot, { recursive: true });
const tmpRoot = resolve("D:/data/agent-research/code-intel/tmp/ui-real");
mkdirSync(tmpRoot, { recursive: true });

const manifest: Json = {
  generatedAt: new Date().toISOString(),
  hostBin,
  dist,
  outRoot,
  sizes: sizes.map((s) => s.label),
  themes,
  workspaces: [],
  errors: [],
};
const manifestPath = join(outRoot, "shots.json");

for (const workspaceArg of workspaces) {
  const workspace = resolve(workspaceArg);
  const label = basename(workspace);
  const entry: Json = { label, workspace, shots: [], errors: [] };
  (manifest.workspaces as Json[]).push(entry);
  if (!existsSync(workspace)) {
    const message = `workspace missing: ${workspace}`;
    (entry.errors as string[]).push(message);
    (manifest.errors as string[]).push(message);
    continue;
  }
  const runDir = mkdtempSync(join(tmpRoot, `shots-${label}-`));
  const profileRoot = join(runDir, "host-profile");
  mkdirSync(profileRoot, { recursive: true });
  const bridge = await startBridge({
    hostBin,
    profileRoot,
    pickFolder: workspace,
    dist,
    logFile: join(runDir, "host-stderr.log"),
  });
  const chrome: ChromeSession = await launchChrome(findChrome(), join(runDir, "chrome"));
  const cdp = chrome.cdp;
  try {
    const opened = (await bridge.rpc("workspace/open", { path: workspace })) as { workspace_id: string; root: string };
    const workspaceId = opened.workspace_id;
    // The host answers during the first scan; wait for the whole graph.
    for (let tries = 0; tries < 900; tries += 1) {
      const status = (await bridge.rpc("codegraph/status", { workspace_id: workspaceId })) as { state: string };
      if (status.state === "ready") break;
      await sleep(200);
    }
    const map = (await bridge.rpc("codegraph/map", { workspace_id: workspaceId, include_tests: false })) as {
      files: MapFile[];
      links: MapLink[];
      truncated?: boolean;
      snapshot?: number;
    };
    const analysis = analyzeMap(map);
    entry.workspaceId = workspaceId;
    entry.files = map.files.length;
    entry.links = map.links.length;
    entry.mapTruncated = map.truncated ?? false;
    entry.largestFolder = analysis.folder;
    entry.ordinaryFile = analysis.ordinary;
    entry.hotFile = analysis.hot;
    let alreadyOpened = false;
    for (const size of sizes) {
      for (const theme of themes) {
        const base = `${label}-${size.label}-${theme}`;
        await cdp.send("Emulation.setDeviceMetricsOverride", {
          width: size.width,
          height: size.height,
          deviceScaleFactor: 1,
          mobile: false,
        });
        alreadyOpened = await openMap(cdp, bridge.url, alreadyOpened, workspace);
        const viewport = await cdp.evaluate<{ w: number; h: number }>(`({ w: window.innerWidth, h: window.innerHeight })`);
        if (viewport.w !== size.width || viewport.h !== size.height) {
          throw new Error(`viewport ${viewport.w}x${viewport.h} != ${size.width}x${size.height}`);
        }
        await cdp.evaluate(`(() => { document.documentElement.dataset.theme = ${JSON.stringify(theme)}; return true; })()`);
        await sleep(350);
        const colorScheme = await cdp.evaluate<string>(
          `getComputedStyle(document.documentElement).colorScheme || getComputedStyle(document.body).backgroundColor`,
        );
        await fitAll(cdp);
        const rect = await cdp.evaluate<{ left: number; top: number; width: number; height: number }>(`(() => {
          const r = document.querySelector('[data-testid="codegraph-canvas"]').getBoundingClientRect();
          return { left: r.left, top: r.top, width: r.width, height: r.height };
        })()`);
        const width = Math.round(rect.width);
        const height = Math.round(rect.height);
        // Same canvas shape CodeMapView passes to layoutGraph (newer builds layout with it).
        const shape = await cdp.evaluate<number>(`(() => {
          const main = document.querySelector('.cg-main');
          const showList = !!document.querySelector('.cg-list');
          const w = (main?.clientWidth ?? 0) - (showList ? 220 : 0);
          const h = (main?.clientHeight ?? 0) - 30;
          return w > 0 && h > 0 ? Math.min(3, Math.max(0.4, w / h)) : 1.6;
        })()`);
        const shaped = analyzeMap(map, shape);
        if (shaped.folder) entry.largestFolder = shaped.folder;
        const rootBox = shaped.layout.frames[0]!;
        const baseRecord: Json = {
          base,
          size: size.label,
          theme,
          colorScheme,
          workspaceId,
          snapshot: map.snapshot ?? null,
          viewport,
          canvas: { width, height },
        };
        (entry.shots as Json[]).push({
          ...baseRecord,
          state: "overview",
          shot: await shot(cdp, join(outRoot, `${base}-overview.png`), size),
        });

        // Zoom into the largest folder: fit-all camera -> pan folder center to canvas center -> wheel zoom.
        if (shaped.folder) {
          const k0 = fitK(rootBox, width, height);
          const cam0 = {
            k: k0,
            x: rootBox.x + rootBox.w / 2 - width / 2 / k0,
            y: rootBox.y + rootBox.h / 2 - height / 2 / k0,
          };
          const folder = shaped.folder;
          const cx = folder.box.x + folder.box.w / 2;
          const cy = folder.box.y + folder.box.h / 2;
          const screenX = rect.left + (cx - cam0.x) * k0;
          const screenY = rect.top + (cy - cam0.y) * k0;
          const centerX = rect.left + width / 2;
          const centerY = rect.top + height / 2;
          await drag(cdp, screenX, screenY, centerX, centerY);
          const fitFolderK = fitK(folder.box, width, height);
          const kTarget = clamp(Math.max(fitFolderK, k0 * 1.15), 0.04, 2.5);
          const factor = kTarget / k0;
          if (factor > 1.01) {
            const totalDelta = -Math.log(factor) / 0.0015;
            const events = 12;
            for (let i = 0; i < events; i += 1) {
              await cdp.send("Input.dispatchMouseEvent", {
                type: "mouseWheel",
                x: centerX,
                y: centerY,
                deltaX: 0,
                deltaY: totalDelta / events,
                modifiers: 0,
              });
              await sleep(25);
            }
          }
          // Release the hover focus frame so the zoomed folder shows its own edges.
          await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 4, y: 4 });
          await sleep(400);
          (entry.shots as Json[]).push({
            ...baseRecord,
            state: "zoom-folder",
            folder: folder.path,
            folderFiles: folder.files,
            zoom: { k0: +k0.toFixed(4), kTarget: +kTarget.toFixed(4), factor: +factor.toFixed(3) },
            shot: await shot(cdp, join(outRoot, `${base}-zoom-folder.png`), size),
          });
        }

        // Ordinary file (median degree among non-test files with edges).
        await fitAll(cdp);
        await selectFileRow(cdp, analysis.ordinary.index, analysis.ordinary.path);
        (entry.shots as Json[]).push({
          ...baseRecord,
          state: "select-file",
          file: analysis.ordinary.path,
          degree: analysis.ordinary.degree,
          shot: await shot(cdp, join(outRoot, `${base}-select-file.png`), size),
        });

        // File with the most edges.
        await fitAll(cdp);
        await selectFileRow(cdp, analysis.hot.index, analysis.hot.path);
        (entry.shots as Json[]).push({
          ...baseRecord,
          state: "select-hub",
          file: analysis.hot.path,
          degree: analysis.hot.degree,
          shot: await shot(cdp, join(outRoot, `${base}-select-hub.png`), size),
        });
      }
    }
  } catch (error) {
    const message = `${label}: ${error instanceof Error ? error.stack ?? error.message : String(error)}`;
    (entry.errors as string[]).push(message);
    (manifest.errors as string[]).push(message);
    try {
      await cdp.screenshot(join(outRoot, `${label}-failure.png`));
    } catch {
      // No page.
    }
  } finally {
    entry.consoleErrors = cdp.consoleErrors;
    entry.exceptions = cdp.exceptions;
    await Bun.write(manifestPath, JSON.stringify(manifest, null, 2));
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
    await sleep(400);
    for (let attempt = 0; attempt < 12; attempt += 1) {
      try {
        rmSync(runDir, { recursive: true, force: true });
        if (!existsSync(runDir)) break;
      } catch {
        // Retry while files unlock.
      }
      await sleep(250);
    }
    if (existsSync(runDir)) entry.cleanupLeft = runDir;
  }
}

await Bun.write(manifestPath, JSON.stringify(manifest, null, 2));
console.log(
  JSON.stringify({
    ok: (manifest.errors as string[]).length === 0,
    out: outRoot,
    manifest: manifestPath,
    workspaces: (manifest.workspaces as Json[]).map((w) => ({
      label: w.label,
      files: w.files,
      shots: (w.shots as Json[]).length,
      errors: (w.errors as string[]).length,
      largestFolder: (w.largestFolder as Json | null)?.path ?? null,
      ordinary: (w.ordinaryFile as Json)?.path ?? null,
      hot: (w.hotFile as Json)?.path ?? null,
    })),
    errors: (manifest.errors as string[]).slice(0, 3),
  }),
);
process.exit((manifest.errors as string[]).length === 0 ? 0 : 1);
