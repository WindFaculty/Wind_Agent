/**
 * Local Decision presentation helpers. Feature-owned, so the mapping from
 * domain states to tones/readings lives in exactly one place for all seven
 * pages. Null telemetry reads `unknown` with a reason, never `0`.
 */
import { relativeAge } from "../../lib/format";
import { reading, unavailable, type ChartPoint, type Reading, type ToneName } from "../../shared/types/common";
import type {
  DecisionKind,
  DecisionLogEntry,
  DecisionRecord,
  DecisionResult,
  LocalRuntimeState,
} from "../../shared/types/localDecision";

export function readNum(value: number | null | undefined, reason: string): Reading<number> {
  return value == null ? unavailable(reason) : reading(value);
}

/** Unix-millisecond timestamps; `relativeAge` wants Unix seconds. */
export function since(millis: number | null, neverLabel = "never"): string {
  if (millis == null) return neverLabel;
  return relativeAge(String(Math.floor(millis / 1000)));
}

export function timestamp(millis: number): string {
  return new Date(millis).toLocaleString();
}

export function bytes(mb: number): string {
  return `${(mb / 1024).toFixed(1)} GB`;
}

export function ratio(value: number, digits = 1): string {
  return `${(value * 100).toFixed(digits)}%`;
}

/** Single-line preview of a decision payload. */
export function preview(text: string, max = 64): string {
  const flat = text.replace(/\s+/g, " ").trim();
  if (flat.length <= max) return flat;
  return `${flat.slice(0, max)}…`;
}

export const KIND_LABEL: Record<DecisionKind, string> = {
  tool_selection: "Tool selection",
  browser_action: "Browser action",
  desktop_action: "Desktop action",
  ui_decision: "UI decision",
  classification: "Classification",
};

export const KIND_OPTIONS = [
  { label: "All kinds", value: "" },
  ...(Object.keys(KIND_LABEL) as DecisionKind[]).map((kind) => ({ label: KIND_LABEL[kind], value: kind })),
];

export const LEVEL_OPTIONS = [
  { label: "All levels", value: "" },
  { label: "Error", value: "error" },
  { label: "Warn", value: "warn" },
  { label: "Info", value: "info" },
  { label: "Debug", value: "debug" },
];

export function kindTone(kind: DecisionKind): ToneName {
  switch (kind) {
    case "tool_selection":
      return "accent";
    case "browser_action":
      return "info";
    case "desktop_action":
      return "warn";
    case "ui_decision":
      return "neutral";
    case "classification":
      return "ok";
  }
}

export function resultTone(result: DecisionResult): ToneName {
  if (result === "accepted") return "ok";
  if (result === "rejected") return "bad";
  return "neutral";
}

export function runtimeStateTone(state: LocalRuntimeState): ToneName {
  switch (state) {
    case "ready":
      return "ok";
    case "loading":
      return "info";
    case "unloaded":
      return "neutral";
    case "error":
      return "bad";
    case "not_configured":
      return "warn";
  }
}

export function runtimeStateLabel(state: LocalRuntimeState): string {
  return state.replace(/_/g, " ");
}

export function logLevelTone(level: DecisionLogEntry["level"]): ToneName {
  if (level === "error") return "bad";
  if (level === "warn") return "warn";
  if (level === "info") return "info";
  return "neutral";
}

export function benchmarkTps(value: number): string {
  return `${value.toFixed(1)} tok/s`;
}

interface Bucket {
  t: number;
  records: DecisionRecord[];
}

function bucketize(records: DecisionRecord[], buckets: number): Bucket[] {
  if (records.length === 0) return [];
  const times = records.map((record) => record.at);
  const min = Math.min(...times);
  const max = Math.max(...times);
  const span = Math.max(1, max - min);
  return Array.from({ length: buckets }, (_, index) => {
    const from = min + (span * index) / buckets;
    const to = index === buckets - 1 ? max + 1 : min + (span * (index + 1)) / buckets;
    return {
      t: Math.round((from + to) / 2),
      records: records.filter((record) => record.at >= from && record.at < to),
    };
  });
}

/** Decisions per equal time bucket, derived from record timestamps. */
export function decisionsOverTime(records: DecisionRecord[], buckets = 12): ChartPoint[] {
  return bucketize(records, buckets).map((bucket) => ({ t: bucket.t, v: bucket.records.length }));
}

/** Mean decision latency per bucket; empty buckets hold the previous mean. */
export function latencyOverTime(records: DecisionRecord[], buckets = 12): ChartPoint[] {
  let last = 0;
  return bucketize(records, buckets).map((bucket) => {
    if (bucket.records.length === 0) return { t: bucket.t, v: last };
    const mean = bucket.records.reduce((sum, record) => sum + record.latencyMs, 0) / bucket.records.length;
    last = Number(mean.toFixed(1));
    return { t: bucket.t, v: last };
  });
}

/** Fallback share (percent) per bucket. */
export function fallbackRateOverTime(records: DecisionRecord[], buckets = 12): ChartPoint[] {
  return bucketize(records, buckets).map((bucket) => {
    if (bucket.records.length === 0) return { t: bucket.t, v: 0 };
    const fallbacks = bucket.records.filter((record) => record.fallback).length;
    return { t: bucket.t, v: Number(((fallbacks / bucket.records.length) * 100).toFixed(1)) };
  });
}
