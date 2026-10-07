/**
 * `features/local-decision` domain contract. Backend branches: Wave C
 * (`desktop/13-local-model-runtime-contract`, `15-local-model-runtime`).
 *
 * This is not a Router provider. The local model makes fast tool/browser/
 * desktop/UI decisions; the cloud LLM keeps the main reasoning.
 */

export type LocalRuntimeState = "not_configured" | "unloaded" | "loading" | "ready" | "error";

export interface LocalModelStatus {
  configured: boolean;
  modelName: string | null;
  quantization: string | null;
  runtime: string | null;
  state: LocalRuntimeState;
  contextWindow: number | null;
  vramMb: number | null;
  runtimeAvailable: boolean;
  reason: string | null;
}

export type DecisionKind =
  | "tool_selection"
  | "browser_action"
  | "desktop_action"
  | "ui_decision"
  | "classification";

export type DecisionResult = "accepted" | "rejected" | "unknown";

export interface DecisionRecord {
  id: string;
  at: number;
  kind: DecisionKind;
  input: string;
  output: string;
  confidence: number | null;
  latencyMs: number;
  fallback: boolean;
  fallbackReason: string | null;
  result: DecisionResult;
}

export interface DecisionLogEntry {
  seq: number;
  at: number;
  level: "debug" | "info" | "warn" | "error";
  message: string;
}

export interface DecisionMetrics {
  requests: number | null;
  decisionLatencyP50Ms: number | null;
  decisionLatencyP95Ms: number | null;
  decodeTps: number | null;
  prefillTps: number | null;
  contextUsedPct: number | null;
  vramUsedMb: number | null;
  successRate: number | null;
  fallbackRate: number | null;
}

export interface LocalRuntimeInfo {
  runtime: string | null;
  status: LocalRuntimeState;
  loadedModel: string | null;
  device: string | null;
  vramMb: number | null;
  vramUsedMb: number | null;
  contextWindow: number | null;
  lastLoadedAt: number | null;
  message: string | null;
}

export interface BenchmarkRun {
  id: string;
  at: number;
  model: string;
  runtime: string;
  loadTimeMs: number;
  vramMb: number;
  ramMb: number;
  prefillTps: number;
  decodeTps: number;
  decisionLatencyP50Ms: number;
  toolSelectionAccuracy: number;
  browserActionAccuracy: number;
  stabilityScore: number;
  cpuPct: number;
  gpuPct: number;
}

export interface DecisionRecordsQuery {
  limit?: number;
  kind?: DecisionKind;
}

export interface DecisionLogsQuery {
  afterSeq?: number;
  limit?: number;
}

export interface RuntimeLoadQuery {
  modelPath?: string;
}
