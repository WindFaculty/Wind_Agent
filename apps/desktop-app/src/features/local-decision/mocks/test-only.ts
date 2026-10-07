/**
 * Local Decision **test-only** fixtures + handlers for the eight `decision_*`
 * V1 commands (`docs/desktop/OWNERSHIP.md` section 3).
 *
 * `desktop/13` wired those commands to the real Rust backend, so the
 * production bootstrap (`app/bootstrap/mocks.ts`) no longer registers them.
 * The test harness (`src/test/mocks.ts`) and `local-decision.test.tsx` register
 * this module explicitly to keep every UI state covered.
 *
 * The local model fixture is the canon `Deem-9B-v1 Q4_K_M` on the candidate
 * `llama.cpp` runtime. The UI must never hard-code an engine, so every runtime
 * string here carries the "(candidate)" suffix and the benchmark runs include
 * the custom Rust/CUDA prototype for comparison.
 *
 * Owner: desktop/13-local-model-runtime-contract + desktop/14-local-model-benchmark
 */
import {
  emitMockEvent,
  ensureMockTicker,
  getMockScene,
  registerMockHandler,
  scenarioList,
} from "../../../shared/ipc/mock";
import type {
  BenchmarkRun,
  DecisionKind,
  DecisionLogEntry,
  DecisionLogsQuery,
  DecisionMetrics,
  DecisionRecord,
  DecisionRecordsQuery,
  DecisionResult,
  LocalModelStatus,
  LocalRuntimeInfo,
  RuntimeLoadQuery,
} from "../../../shared/types/localDecision";

const HOUR_MS = 3_600_000;
const DAY_MS = 86_400_000;

const KINDS: DecisionKind[] = ["tool_selection", "browser_action", "desktop_action", "ui_decision", "classification"];

const KIND_INPUT: Record<DecisionKind, string[]> = {
  tool_selection: [
    '{"intent":"inspect the current scene","tools":["file_read","shell","browser_navigate","render_shot"]}',
    '{"intent":"continue the film pipeline","tools":["asset_import","file_write","render_shot"]}',
    '{"intent":"check the render queue","tools":["shell","file_read","browser_navigate"]}',
  ],
  browser_action: [
    '{"goal":"open the provider usage page","page":"https://openrouter.example/activity","actions":["click","type","scroll"]}',
    '{"goal":"download the released installer","page":"https://windagent.example/releases","actions":["click","wait"]}',
  ],
  desktop_action: [
    '{"goal":"focus the editor window","windows":["Visual Studio Code","Blender","Unreal Editor"]}',
    '{"goal":"export the current timeline","apps":["DaVinci Resolve"],"screen":"primary"}',
  ],
  ui_decision: [
    '{"surface":"router/providers","question":"show the credential warning banner?"}',
    '{"surface":"film/editor","question":"collapse the shot list panel?"}',
  ],
  classification: [
    '{"text":"render shot 042 take 3 with the glass HUD material","labels":["render","asset","edit","browse"]}',
    '{"text":"import the hull panel texture set into the asset library","labels":["render","asset","edit","browse"]}',
  ],
};

const KIND_OUTPUT: Record<DecisionKind, string[]> = {
  tool_selection: [
    '{"tool":"file_read","args":{"path":"storyboard/ep1.md"},"reason":"the intent names an existing document"}',
    '{"tool":"render_shot","args":{"shot":"shot-042","take":3},"reason":"explicit render request"}',
    '{"tool":"shell","args":{"command":"wind queue status"},"reason":"queue inspection is cheapest"}',
  ],
  browser_action: [
    '{"action":"click","selector":"[data-testid=usage-tab]","confidence":"high"}',
    '{"action":"type","selector":"input[name=search]","text":"Deem-9B-v1"}',
  ],
  desktop_action: [
    '{"action":"focus_window","title":"Visual Studio Code","method":"os_focus"}',
    '{"action":"send_keys","app":"DaVinci Resolve","keys":"ctrl+shift+e"}',
  ],
  ui_decision: [
    '{"decision":"show","surface":"router/providers","variant":"warn-banner"}',
    '{"decision":"collapse","surface":"film/editor","panel":"shot-list"}',
  ],
  classification: [
    '{"label":"render","score":0.94}',
    '{"label":"asset","score":0.91}',
  ],
};

const FALLBACK_REASONS = [
  "confidence below threshold (0.55)",
  "model output failed schema validation",
  "latency budget exceeded (250 ms)",
  "runtime queue saturated",
];

function buildFixtures(): {
  status: LocalModelStatus;
  metrics: DecisionMetrics;
  runtime: LocalRuntimeInfo;
  records: DecisionRecord[];
  logs: DecisionLogEntry[];
  benchmarks: BenchmarkRun[];
} {
  const now = Date.now();

  const status: LocalModelStatus = {
    configured: true,
    modelName: "Deem-9B-v1",
    quantization: "Q4_K_M",
    runtime: "llama.cpp (candidate)",
    state: "ready",
    contextWindow: 32768,
    vramMb: 12288,
    runtimeAvailable: true,
    reason: null,
  };

  const metrics: DecisionMetrics = {
    requests: 1284,
    decisionLatencyP50Ms: 42,
    decisionLatencyP95Ms: 96,
    decodeTps: 58.4,
    prefillTps: 410,
    contextUsedPct: 18.5,
    vramUsedMb: 8620,
    successRate: 0.982,
    fallbackRate: 0.011,
  };

  const runtime: LocalRuntimeInfo = {
    runtime: "llama.cpp (candidate)",
    status: "ready",
    loadedModel: "Deem-9B-v1",
    device: "CUDA0 · RTX 4090 (24 GB)",
    vramMb: 12288,
    vramUsedMb: 8620,
    contextWindow: 32768,
    lastLoadedAt: now - 5 * HOUR_MS,
    message: null,
  };

  const records: DecisionRecord[] = Array.from({ length: 30 }, (_, index) => {
    const kind = KINDS[index % KINDS.length] ?? "tool_selection";
    const inputs = KIND_INPUT[kind];
    const outputs = KIND_OUTPUT[kind];
    const fallback = index > 0 && index % 9 === 0;
    const result: DecisionResult = fallback
      ? index % 18 === 0
        ? "rejected"
        : "accepted"
      : index % 7 === 3
        ? "rejected"
        : index % 5 === 4
          ? "unknown"
          : "accepted";
    const confidence = index % 11 === 6 ? null : fallback ? 0.38 + ((index * 7) % 12) / 100 : 0.71 + ((index * 13) % 28) / 100;
    return {
      id: `dec-${String(index + 1).padStart(4, "0")}`,
      at: now - index * 2.4 * HOUR_MS,
      kind,
      input: inputs[index % inputs.length] ?? "{}",
      output: outputs[index % outputs.length] ?? "{}",
      confidence: confidence == null ? null : Number(confidence.toFixed(3)),
      latencyMs: fallback ? 110 + ((index * 17) % 80) : 24 + ((index * 13) % 35),
      fallback,
      fallbackReason: fallback ? FALLBACK_REASONS[index % FALLBACK_REASONS.length] ?? "confidence below threshold" : null,
      result,
    };
  });

  const logTemplates: { level: DecisionLogEntry["level"]; message: string }[] = [
    { level: "info", message: "runtime initialized: llama.cpp (candidate) · Deem-9B-v1 Q4_K_M" },
    { level: "info", message: "model loaded in 1820 ms · 6780 MB VRAM" },
    { level: "debug", message: "context window 32768 · flash attention enabled" },
    { level: "debug", message: "tool_selection accepted in 38 ms (confidence 0.93)" },
    { level: "info", message: "browser_action accepted in 46 ms (confidence 0.88)" },
    { level: "debug", message: "classification accepted in 27 ms (label=render)" },
    { level: "warn", message: "fallback: confidence below threshold (0.55) — main model answered" },
    { level: "info", message: "desktop_action accepted in 52 ms (focus_window)" },
    { level: "debug", message: "ui_decision accepted in 19 ms (collapse shot-list)" },
    { level: "error", message: "tool_selection rejected: output failed schema validation" },
    { level: "info", message: "decode 58.4 tok/s · prefill 410 tok/s (rolling 60 s)" },
    { level: "debug", message: "kv cache reuse 41% on repeated storyboard prompts" },
    { level: "warn", message: "latency budget exceeded (250 ms) — decision forwarded to main model" },
    { level: "info", message: "runtime probe ok · device CUDA0 · 8620/12288 MB VRAM" },
    { level: "debug", message: "queue depth 1 · 0 requests dropped" },
  ];
  const logs: DecisionLogEntry[] = Array.from({ length: 40 }, (_, index) => {
    const template = logTemplates[index % logTemplates.length] ?? logTemplates[0]!;
    return { seq: index + 1, at: now - (40 - index) * 90_000, level: template.level, message: template.message };
  });

  const benchmarks: BenchmarkRun[] = [
    {
      id: "bench-llama-q4",
      at: now - 3 * DAY_MS,
      model: "Deem-9B-v1 (Q4_K_M)",
      runtime: "llama.cpp",
      loadTimeMs: 1820,
      vramMb: 6780,
      ramMb: 1240,
      prefillTps: 410,
      decodeTps: 58.4,
      decisionLatencyP50Ms: 42,
      toolSelectionAccuracy: 0.941,
      browserActionAccuracy: 0.887,
      stabilityScore: 0.982,
      cpuPct: 38,
      gpuPct: 74,
    },
    {
      id: "bench-llama-q5",
      at: now - 2 * DAY_MS,
      model: "Deem-9B-v1 (Q5_K_M)",
      runtime: "llama.cpp",
      loadTimeMs: 2310,
      vramMb: 8120,
      ramMb: 1310,
      prefillTps: 372,
      decodeTps: 49.7,
      decisionLatencyP50Ms: 51,
      toolSelectionAccuracy: 0.948,
      browserActionAccuracy: 0.891,
      stabilityScore: 0.976,
      cpuPct: 41,
      gpuPct: 82,
    },
    {
      id: "bench-rust-cuda",
      at: now - 1 * DAY_MS,
      model: "Deem-9B-v1 (Q4_K_M)",
      runtime: "custom Rust/CUDA prototype",
      loadTimeMs: 2980,
      vramMb: 7040,
      ramMb: 980,
      prefillTps: 455,
      decodeTps: 63.1,
      decisionLatencyP50Ms: 36,
      toolSelectionAccuracy: 0.902,
      browserActionAccuracy: 0.833,
      stabilityScore: 0.884,
      cpuPct: 29,
      gpuPct: 91,
    },
  ];

  return { status, metrics, runtime, records, logs, benchmarks };
}

/**
 * Canon fixture objects, exported so tests can spread and flip them (e.g. a
 * NOT CONFIGURED status) before re-registering a handler.
 */
export const decisionFixtures = buildFixtures();

interface DecisionMockState {
  status: LocalModelStatus;
  metrics: DecisionMetrics;
  runtime: LocalRuntimeInfo;
  records: DecisionRecord[];
  logs: DecisionLogEntry[];
  benchmarks: BenchmarkRun[];
  tick: number;
}

let state: DecisionMockState = buildState();

function buildState(): DecisionMockState {
  const fixtures = structuredClone(decisionFixtures);
  return { ...fixtures, tick: 0 };
}

function nextSeq(): number {
  return (state.logs[state.logs.length - 1]?.seq ?? 0) + 1;
}

function appendLog(level: DecisionLogEntry["level"], message: string, at = Date.now()): void {
  state.logs.push({ seq: nextSeq(), at, level, message });
  if (state.logs.length > 400) state.logs.splice(0, state.logs.length - 400);
}

function register<Q, R>(command: string, handler: (query: Q) => R | Promise<R>): void {
  registerMockHandler(command, async (raw) => handler((raw ?? {}) as Q));
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * Live producer: one decision every 5 s. Emits `decision.request` first, then
 * `decision.fallback` when the local model hands off, then `decision.result`,
 * and finally `decision.performance.updated`.
 */
function startTicker(): void {
  ensureMockTicker("decision-records", 5000, () => {
    if (getMockScene().mode !== "live") return;
    state.tick += 1;
    const tick = state.tick;
    const kind = KINDS[tick % KINDS.length] ?? "tool_selection";
    const inputs = KIND_INPUT[kind];
    const outputs = KIND_OUTPUT[kind];
    const fallback = tick % 7 === 0;
    const result: DecisionResult = tick % 11 === 0 ? "rejected" : "accepted";
    const record: DecisionRecord = {
      id: `dec-live-${String(tick).padStart(4, "0")}`,
      at: Date.now(),
      kind,
      input: inputs[tick % inputs.length] ?? "{}",
      output: outputs[tick % outputs.length] ?? "{}",
      confidence: fallback ? 0.44 : Number((0.74 + ((tick * 17) % 25) / 100).toFixed(3)),
      latencyMs: fallback ? 118 : 26 + ((tick * 13) % 40),
      fallback,
      fallbackReason: fallback ? FALLBACK_REASONS[tick % FALLBACK_REASONS.length] ?? "confidence below threshold" : null,
      result,
    };

    state.records.unshift({ ...record });
    if (state.records.length > 200) state.records.length = 200;

    appendLog("debug", `decision requested: ${record.kind} (${record.id})`);
    emitMockEvent("decision.request", { record: { ...record, result: "unknown", latencyMs: 0 } });
    if (fallback) {
      appendLog("warn", `fallback (${record.id}): ${record.fallbackReason ?? "local model handed off"}`);
      emitMockEvent("decision.fallback", { record: { ...record } });
    }
    appendLog("info", `decision ${record.result}: ${record.kind} (${record.id}) in ${Math.round(record.latencyMs)} ms`);
    emitMockEvent("decision.result", { record: { ...record } });

    const requests = (state.metrics.requests ?? 0) + 1;
    const fallbackRate = Number((((state.metrics.fallbackRate ?? 0) * (requests - 1) + (fallback ? 1 : 0)) / requests).toFixed(4));
    const successRate = Number((((state.metrics.successRate ?? 1) * (requests - 1) + (result === "rejected" ? 0 : 1)) / requests).toFixed(4));
    state.metrics = {
      ...state.metrics,
      requests,
      fallbackRate,
      successRate,
      decodeTps: Number(((state.metrics.decodeTps ?? 58.4) + Math.sin(tick / 3) * 1.2).toFixed(1)),
      contextUsedPct: Number(Math.min(95, (state.metrics.contextUsedPct ?? 18.5) + (tick % 5) * 0.1).toFixed(1)),
    };
    emitMockEvent("decision.performance.updated", { metrics: { ...state.metrics } });
  });
}

export function registerDecisionTestMocks(): void {
  state = buildState();

  register<undefined, LocalModelStatus>("decision_status_get", () => ({ ...state.status }));

  register<{ query?: DecisionRecordsQuery }, DecisionRecord[]>("decision_records_list", ({ query }) => {
    const filters = query ?? {};
    const rows = state.records
      .filter((record) => !filters.kind || record.kind === filters.kind)
      .sort((a, b) => b.at - a.at)
      .map((record) => ({ ...record }));
    return scenarioList(filters.limit != null ? rows.slice(0, filters.limit) : rows);
  });

  register<{ query?: DecisionLogsQuery }, DecisionLogEntry[]>("decision_logs_list", ({ query }) => {
    const filters = query ?? {};
    const rows = state.logs
      .filter((entry) => filters.afterSeq == null || entry.seq > filters.afterSeq)
      .sort((a, b) => a.seq - b.seq)
      .map((entry) => ({ ...entry }));
    return scenarioList(filters.limit != null ? rows.slice(-filters.limit) : rows);
  });

  register<undefined, DecisionMetrics>("decision_metrics_get", () => ({ ...state.metrics }));

  register<undefined, LocalRuntimeInfo>("decision_runtime_get", () => ({ ...state.runtime }));

  register<{ query?: RuntimeLoadQuery }, LocalRuntimeInfo>("decision_runtime_load", async ({ query }) => {
    if (state.runtime.status === "loading") return { ...state.runtime };
    const requested = query?.modelPath?.trim();
    const model = requested || state.runtime.loadedModel || state.status.modelName || "Deem-9B-v1";
    state.runtime = { ...state.runtime, status: "loading", message: `Loading ${model}…` };
    state.status = { ...state.status, state: "loading" };
    appendLog("info", `loading model: ${model}`);
    emitMockEvent("decision.runtime.updated", { runtime: { ...state.runtime } });

    await delay(1200);

    state.runtime = {
      ...state.runtime,
      status: "ready",
      loadedModel: requested || model,
      lastLoadedAt: Date.now(),
      message: null,
    };
    state.status = { ...state.status, state: "ready", runtimeAvailable: true, reason: null };
    appendLog("info", `model loaded: ${state.runtime.loadedModel}`);
    emitMockEvent("decision.runtime.updated", { runtime: { ...state.runtime } });
    return { ...state.runtime };
  });

  register<undefined, LocalRuntimeInfo>("decision_runtime_unload", () => {
    state.runtime = {
      ...state.runtime,
      status: "unloaded",
      loadedModel: null,
      lastLoadedAt: null,
      vramUsedMb: null,
      message: "Model unloaded; decisions use the main model until a runtime is loaded again.",
    };
    state.status = { ...state.status, state: "unloaded" };
    appendLog("info", "model unloaded");
    emitMockEvent("decision.runtime.updated", { runtime: { ...state.runtime } });
    return { ...state.runtime };
  });

  register<undefined, BenchmarkRun[]>("decision_benchmarks_list", () =>
    scenarioList(state.benchmarks.map((run) => ({ ...run }))),
  );

  startTicker();
}
