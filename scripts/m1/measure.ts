/**
 * M1 measurements: latency (TC-M1-014), startup (TC-M1-019) and memory
 * (TC-M1-017) against the real desktop app.
 *
 * Usage:
 *   bun scripts/m1/measure.ts latency --out <out.json> [--keep]
 *   bun scripts/m1/measure.ts startup --out <out.json> [--sessions 1000] [--events 200]
 *   bun scripts/m1/measure.ts memory  --out <out.json> [--files 10000]
 *
 * The latency measurement starts a fake OpenAI-Chat SSE provider on loopback
 * and installs a dummy key through the platform credential store (production
 * namespace); the key is deleted afterwards and is never a real key. Startup
 * and memory use the release executable from `bun run build`, which has the
 * production profile and needs no provider keys.
 *
 * Reports are JSON files with the raw samples plus pass flags:
 *   latency: p95_ms <= 100 (NFR-M1-001)
 *   startup: usable_ms < 2000 and worst_frame_gap_ms < 250 (NFR-M1-006)
 *   memory:  max private bytes < 300 MB for the idle runtime host (NFR-M1-004)
 */

import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { launch, repoRoot, runPowerShell, type DesktopSession } from "./cdp";
import {
  createSession,
  deleteIndex,
  descendantsOf,
  openRecentWorkspace,
  rpcOk,
  seedWorkspaces,
  sendPrompt,
  sleep,
  waitFor,
  writeProfileSettings,
  writeUserCatalog,
} from "./support";

type Measure = "latency" | "startup" | "memory";

interface Options {
  measure: Measure;
  out: string;
  keep: boolean;
  sessions: number;
  events: number;
  files: number;
}

function parseOptions(argv: string[]): Options {
  const measure = argv[0] as Measure;
  if (!["latency", "startup", "memory"].includes(measure)) {
    throw new Error("usage: measure.ts <latency|startup|memory> --out <file.json>");
  }
  const value = (flag: string, fallback: string): string => {
    const index = argv.indexOf(flag);
    return index >= 0 ? (argv[index + 1] ?? fallback) : fallback;
  };
  return {
    measure,
    out: resolve(value("--out", join(repoRoot, "m1-measure", `${measure}.json`))),
    keep: argv.includes("--keep"),
    sessions: Number(value("--sessions", "1000")),
    events: Number(value("--events", "200")),
    files: Number(value("--files", "10000")),
  };
}

function freshProfile(prefix: string): string {
  return mkdtempSync(join(tmpdir(), `${prefix}-`));
}

function writeReport(options: Options, report: Record<string, unknown>): void {
  mkdirSync(dirname(options.out), { recursive: true });
  writeFileSync(options.out, `${JSON.stringify(report, null, 2)}\n`);
  console.log(JSON.stringify(report, null, 2));
}

function cargoExample(
  packageName: string,
  example: string,
  args: string[],
): string {
  const child = Bun.spawnSync(
    ["cargo", "run", "-q", "-p", packageName, "--example", example, "--locked", "--", ...args],
    { cwd: repoRoot, stdout: "pipe", stderr: "pipe" },
  );
  if (child.exitCode !== 0) {
    throw new Error(
      `${packageName}/${example} failed: ${child.stderr.toString() || child.stdout.toString()}`,
    );
  }
  return child.stdout.toString().trim();
}

function percentile(sorted: number[], fraction: number): number {
  if (sorted.length === 0) return 0;
  const index = Math.min(sorted.length - 1, Math.max(0, Math.ceil(fraction * sorted.length) - 1));
  return sorted[index] ?? 0;
}

async function measureLatency(options: Options): Promise<void> {
  const started = Date.now();
  const profileRoot = freshProfile("windagent-m1-latency");
  const nonce = crypto.randomUUID().slice(0, 8);
  const deltas = 200;
  const markers = Array.from({ length: deltas }, (_, index) => `M1LAT-${index}-${nonce}`);
  const sentAt = new Map<string, number>();

  const encoder = new TextEncoder();
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    idleTimeout: 120,
    async fetch(request) {
      const url = new URL(request.url);
      if (url.pathname === "/v1/models") {
        return Response.json({ data: [{ id: "m1lat" }] });
      }
      if (url.pathname !== "/v1/chat/completions") {
        return new Response("not found", { status: 404 });
      }
      await request.body?.cancel();
      let index = 0;
      let finished = false;
      const stream = new ReadableStream<Uint8Array>({
        async pull(controller) {
          if (index < markers.length) {
            const marker = markers[index++] as string;
            if (!sentAt.has(marker)) sentAt.set(marker, Date.now());
            const event = {
              id: "m1lat",
              model: "m1lat",
              choices: [{ index: 0, delta: { content: `${marker} ` } }],
            };
            controller.enqueue(encoder.encode(`data: ${JSON.stringify(event)}\n\n`));
            await Bun.sleep(10);
            return;
          }
          if (!finished) {
            finished = true;
            controller.enqueue(
              encoder.encode(
                `data: ${JSON.stringify({
                  id: "m1lat",
                  model: "m1lat",
                  choices: [{ index: 0, delta: {}, finish_reason: "stop" }],
                })}\n\n`,
              ),
            );
            controller.enqueue(encoder.encode("data: [DONE]\n\n"));
            controller.close();
          }
        },
      });
      return new Response(stream, {
        headers: {
          "content-type": "text/event-stream",
          "cache-control": "no-cache",
        },
      });
    },
  });
  const port = server.port;

  const providerId = "m1lat";
  writeUserCatalog(
    profileRoot,
    [
      {
        id: providerId,
        name: "M1 latency provider",
        protocol: "openai_chat",
        base_url: `http://127.0.0.1:${port}/v1`,
        auth: "bearer",
        include_usage: false,
      },
    ],
    [
      {
        provider_id: providerId,
        model_id: "m1lat",
        display_name: "M1 latency model",
        context_window: 128000,
        max_output_tokens: 4096,
        supports_tools: false,
        supports_reasoning: false,
      },
    ],
  );
  writeProfileSettings(profileRoot, {
    defaultModel: { provider_id: providerId, model_id: "m1lat" },
  });
  seedWorkspaces(profileRoot, [{ root: repoRoot, name: "windagent" }]);
  cargoExample("windagent-platform", "secret_canary", [
    "--profile",
    "production",
    "--write-dummy",
    providerId,
  ]);

  let app: DesktopSession | null = null;
  try {
    app = await launch({ mode: "release", profileRoot });
    await openRecentWorkspace(app);
    const sessionId = await createSession(app);

    let resolveSamples: (samples: Record<string, number>) => void = () => undefined;
    let rejectSamples: (error: Error) => void = () => undefined;
    const samplesPromise = new Promise<Record<string, number>>((resolvePromise, reject) => {
      resolveSamples = resolvePromise;
      rejectSamples = reject;
    });
    const samplesTimer = setTimeout(
      () => rejectSamples(new Error("latency binding did not finish")),
      90_000,
    );
    await app.cdp.addBinding("waLatency", (payload) => {
      const data = payload as { done?: boolean; samples?: Record<string, number> } | null;
      if (!data?.done || !data.samples) return;
      clearTimeout(samplesTimer);
      resolveSamples(data.samples);
    });

    await app.cdp.evaluate(`(() => {
      const markers = ${JSON.stringify(markers)};
      const expected = new Set(markers);
      const seen = new Set();
      window.__waLatency = {};
      const scan = () => {
        const panel = document.querySelector(".chat-panel");
        const text = panel ? (panel.textContent ?? "") : "";
        const matches = text.match(/M1LAT-\\d+-[A-Za-z0-9]+/g) ?? [];
        for (const marker of matches) {
          if (expected.has(marker) && !seen.has(marker)) {
            seen.add(marker);
            window.__waLatency[marker] = Date.now();
          }
        }
        window.waLatency(JSON.stringify({
          done: seen.size >= expected.size,
          samples: window.__waLatency,
        }));
      };
      const observer = new MutationObserver(scan);
      const panel = document.querySelector(".chat-panel");
      if (panel) observer.observe(panel, { subtree: true, childList: true, characterData: true });
      window.__waObserver = observer;
      window.__waInterval = setInterval(scan, 250);
      scan();
      return true;
    })()`);

    await sendPrompt(app, "Reply with a short greeting.");
    const appearedAt = await samplesPromise;
    await app.cdp.evaluate(
      `window.__waObserver?.disconnect(); clearInterval(window.__waInterval); true`,
    );
    await app.cdp.screenshot(join(dirname(options.out), "latency.png"));

    const samples = markers
      .filter((marker) => appearedAt[marker] !== undefined && sentAt.has(marker))
      .map((marker) => ({
        marker,
        sent_ms: sentAt.get(marker) as number,
        appeared_ms: appearedAt[marker],
        latency_ms: (appearedAt[marker] as number) - (sentAt.get(marker) as number),
      }))
      .filter((sample) => sample.latency_ms >= 0 && sample.latency_ms < 60_000);
    const sorted = samples.map((sample) => sample.latency_ms).sort((left, right) => left - right);
    const p50 = percentile(sorted, 0.5);
    const p95 = percentile(sorted, 0.95);
    const max = sorted.at(-1) ?? 0;
    const pass = p95 <= 100 && samples.length >= deltas / 2;

    writeReport(options, {
      measure: "latency",
      tc: "TC-M1-014",
      nfr: "NFR-M1-001",
      started: new Date(started).toISOString(),
      duration_ms: Date.now() - started,
      profile_root: profileRoot,
      session_id: sessionId,
      deltas_sent: deltas,
      samples_observed: samples.length,
      p50_ms: p50,
      p95_ms: p95,
      max_ms: max,
      pass,
      samples,
    });
  } finally {
    if (app && !options.keep) {
      await app.close();
    }
    server.stop(true);
    try {
      cargoExample("windagent-platform", "secret_canary", [
        "--profile",
        "production",
        "--delete-dummy",
        providerId,
      ]);
    } catch {
      // The dummy key may not have been written; nothing to clean up.
    }
  }
}

async function measureStartup(options: Options): Promise<void> {
  const started = Date.now();
  const profileRoot = freshProfile("windagent-m1-startup");
  const generator = cargoExample("windagent-session-store", "generate_profile", [
    profileRoot,
    String(options.sessions),
    String(options.events),
    repoRoot,
  ]);
  deleteIndex(profileRoot);

  let app: DesktopSession | null = null;
  try {
    app = await launch({ mode: "release", profileRoot });
    const cdp = app.cdp;
    // CDP initially attaches to `about:blank`; installing the recorder before
    // the app document exists would lose it on navigation.
    await cdp.waitForExpression(
      `location.href !== "about:blank" && document.readyState !== "loading" && document.body !== null`,
      60_000,
    );
    // Frame-gap recorder: measure the worst gap between animation frames from
    // the moment the app document is live until the rebuild finishes.
    await cdp.evaluate(`(() => {
      window.__waFrameMax = 0;
      window.__waFrameCount = 0;
      let last = null;
      const tick = (time) => {
        if (last !== null) {
          const gap = time - last;
          if (gap > window.__waFrameMax) window.__waFrameMax = gap;
        }
        last = time;
        window.__waFrameCount += 1;
        requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
      return true;
    })()`);

    await cdp.waitForSelector('[data-testid="start-screen"]', 120_000);
    await cdp.waitForExpression(
      `(() => {
        const button = document.querySelector('[data-testid="open-folder"]');
        return button instanceof HTMLButtonElement && !button.disabled;
      })()`,
      120_000,
    );
    const usableMs = Date.now() - app.spawnedAt;

    // The M2 start screen fills the recent list after the open control is live.
    await cdp.waitForSelector('[data-testid="recent-open"]', 60_000);
    await cdp.click('[data-testid="recent-open"]');
    await cdp.waitForSelector('[data-testid="workspace-view"]', 60_000);
    const workspaceReadyMs = Date.now() - app.spawnedAt;

    let indexReadyMs: number | null = null;
    let worstFrameGap = 0;
    let evaluateRoundTripMax = 0;
    let hostRoundTripMax = 0;
    while (Date.now() - started < 180_000) {
      const pingStarted = Date.now();
      await cdp.evaluate<number>("1");
      evaluateRoundTripMax = Math.max(evaluateRoundTripMax, Date.now() - pingStarted);

      const probeStarted = Date.now();
      const status = await rpcOk<{ index: { state: string; progress: number } }>(
        app,
        "host/status",
      );
      hostRoundTripMax = Math.max(hostRoundTripMax, Date.now() - probeStarted);
      if (status.index.state === "ready") {
        indexReadyMs = Date.now() - app.spawnedAt;
        // Let the UI settle for one more second after the rebuild swap.
        await sleep(1_000);
        break;
      }
      await sleep(100);
    }
    worstFrameGap = await cdp.evaluate<number>(`window.__waFrameMax ?? 0`);
    await cdp.screenshot(join(dirname(options.out), "startup.png"));

    const pass = usableMs < 2_000 && worstFrameGap < 250;
    writeReport(options, {
      measure: "startup",
      tc: "TC-M1-019",
      nfr: "NFR-M1-006",
      started: new Date(started).toISOString(),
      duration_ms: Date.now() - started,
      profile_root: profileRoot,
      generated: generator,
      sessions: options.sessions,
      events_per_session: options.events,
      spawned_at: new Date(app.spawnedAt).toISOString(),
      target_seen_ms: app.targetSeenAt - app.spawnedAt,
      cdp_connected_ms: app.connectedAt - app.spawnedAt,
      usable_ms: usableMs,
      usable_after_connect_ms: usableMs - (app.connectedAt - app.spawnedAt),
      workspace_ready_ms: workspaceReadyMs,
      index_ready_ms: indexReadyMs,
      worst_frame_gap_ms: worstFrameGap,
      cdp_evaluate_round_trip_max_ms: evaluateRoundTripMax,
      host_status_round_trip_max_ms: hostRoundTripMax,
      open_control_responded: true,
      pass,
    });
  } finally {
    if (app && !options.keep) await app.close();
  }
}

interface MemorySample {
  at: number;
  processes: { pid: number; working_set: number; private_bytes: number }[];
}

function sampleHosts(hostPids: number[]): MemorySample["processes"] {
  if (hostPids.length === 0) return [];
  const ids = hostPids.join(",");
  const raw = runPowerShell(
    `Get-Process -Id ${ids} -ErrorAction SilentlyContinue | Select-Object Id,WorkingSet64,PrivateMemorySize64 | ConvertTo-Json -Compress`,
    30_000,
  );
  if (!raw) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return [];
  }
  const rows = Array.isArray(parsed) ? parsed : [parsed];
  return rows.map((row) => {
    const entry = row as { Id?: number; WorkingSet64?: number; PrivateMemorySize64?: number };
    return {
      pid: Number(entry.Id ?? 0),
      working_set: Number(entry.WorkingSet64 ?? 0),
      private_bytes: Number(entry.PrivateMemorySize64 ?? 0),
    };
  });
}

function createManyFiles(root: string, count: number): void {
  mkdirSync(root, { recursive: true });
  const perDirectory = 100;
  for (let index = 0; index < count; index += 1) {
    const directory = join(root, `d${String(Math.floor(index / perDirectory)).padStart(3, "0")}`);
    if (index % perDirectory === 0) mkdirSync(directory, { recursive: true });
    writeFileSync(join(directory, `f${String(index % perDirectory).padStart(3, "0")}.txt`), `${index}\n`);
  }
}

async function measureMemory(options: Options): Promise<void> {
  const started = Date.now();
  const profileRoot = freshProfile("windagent-m1-memory");
  const fixtureRoot = join(profileRoot, "..", `${basename(profileRoot)}-fixtures`);
  const fixtureA = join(fixtureRoot, "a");
  const fixtureB = join(fixtureRoot, "b");
  createManyFiles(fixtureA, options.files);
  createManyFiles(fixtureB, options.files);
  seedWorkspaces(profileRoot, [
    { root: repoRoot, name: "windagent" },
    { root: fixtureA, name: "fixture-a" },
    { root: fixtureB, name: "fixture-b" },
  ]);

  let app: DesktopSession | null = null;
  try {
    app = await launch({ mode: "release", profileRoot });
    // First workspace through the visible start-screen control.
    await openRecentWorkspace(app);
    // The other two need the native folder dialog, which CDP cannot drive;
    // open them through the bridge (the same call the UI makes) and reload so
    // the workspace tabs render them.
    for (const workspace of [fixtureA, fixtureB]) {
      await rpcOk(app, "workspace/open", { path: workspace });
    }
    const session = app;
    await session.cdp.send("Page.reload", { ignoreCache: true });
    await app.cdp.waitForSelector('[data-testid="app-shell"]', 120_000);
    await waitFor(
      () =>
        session.cdp
          .evaluate<number>(
            `document.querySelectorAll('[data-testid="workspace-option"]').length`,
          )
          .then((count) => (count >= 3 ? count : null)),
      120_000,
      "three open workspace tabs",
    );
    await app.cdp.screenshot(join(dirname(options.out), "memory-workspaces.png"));

    await sleep(30_000);
    const hostPids = descendantsOf(app.pid)
      .filter((row) => row.Name.toLowerCase() === "windagent-runtime-host.exe")
      .map((row) => row.ProcessId);
    if (hostPids.length === 0) throw new Error("no runtime host child process found");

    const samples: MemorySample[] = [];
    for (let index = 0; index < 30; index += 1) {
      samples.push({ at: Date.now() - started, processes: sampleHosts(hostPids) });
      await sleep(1_000);
    }
    await app.cdp.screenshot(join(dirname(options.out), "memory-final.png"));

    const byPid = new Map<number, { working: number[]; private: number[] }>();
    for (const pid of hostPids) byPid.set(pid, { working: [], private: [] });
    for (const sample of samples) {
      for (const process of sample.processes) {
        const entry = byPid.get(process.pid);
        if (!entry) continue;
        entry.working.push(process.working_set);
        entry.private.push(process.private_bytes);
      }
    }
    const processes = [...byPid.entries()].map(([pid, values]) => ({
      pid,
      samples: values.private.length,
      working_set_max_bytes: Math.max(0, ...values.working),
      working_set_avg_bytes:
        values.working.length === 0
          ? 0
          : Math.round(values.working.reduce((sum, value) => sum + value, 0) / values.working.length),
      private_bytes_max: Math.max(0, ...values.private),
      private_bytes_avg:
        values.private.length === 0
          ? 0
          : Math.round(values.private.reduce((sum, value) => sum + value, 0) / values.private.length),
    }));
    const maxPrivate = Math.max(0, ...processes.map((process) => process.private_bytes_max));
    const maxWorking = Math.max(0, ...processes.map((process) => process.working_set_max_bytes));
    const pass = maxPrivate < 300 * 1024 * 1024;

    writeReport(options, {
      measure: "memory",
      tc: "TC-M1-017",
      nfr: "NFR-M1-004",
      started: new Date(started).toISOString(),
      duration_ms: Date.now() - started,
      profile_root: profileRoot,
      fixtures: { a: fixtureA, b: fixtureB, files_each: options.files },
      workspaces_open: 3,
      workspaces_opened_via: "start-screen recent control, then bridge workspace/open + reload for the other two (the native folder dialog is not CDP-drivable)",
      idle_s: 30,
      sample_s: 30,
      host_processes: processes,
      private_bytes_max: maxPrivate,
      private_bytes_max_mb: Math.round((maxPrivate / (1024 * 1024)) * 10) / 10,
      working_set_max_mb: Math.round((maxWorking / (1024 * 1024)) * 10) / 10,
      samples: samples.length,
      pass,
    });
  } finally {
    if (app && !options.keep) await app.close();
  }
}

async function main(): Promise<void> {
  const options = parseOptions(Bun.argv.slice(2));
  switch (options.measure) {
    case "latency":
      await measureLatency(options);
      break;
    case "startup":
      await measureStartup(options);
      break;
    case "memory":
      await measureMemory(options);
      break;
  }
}

main().catch((error) => {
  console.error(error instanceof Error ? error.stack ?? error.message : String(error));
  process.exitCode = 1;
});
