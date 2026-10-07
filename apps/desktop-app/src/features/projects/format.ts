/**
 * Project-local presentation helpers. Feature-owned (no shared edits): status
 * tones, byte/duration formatting and the millisecond-safe age wrapper.
 */
import { relativeAge } from "../../lib/format";
import { reading, unavailable, type Reading, type ToneName } from "../../shared/types/common";
import type { OutputStatus } from "../../shared/types/projects";

export const OUTPUT_STATUS_OPTIONS = [
  { label: "All statuses", value: "all" },
  { label: "Ready", value: "ready" },
  { label: "Exporting", value: "exporting" },
  { label: "Failed", value: "failed" },
];

export function statusTone(status: OutputStatus): ToneName {
  if (status === "ready") return "ok";
  if (status === "exporting") return "warn";
  return "bad";
}

/** Output timestamps are Unix milliseconds; `relativeAge` takes seconds. */
export function relativeAgeMs(ms: number | null, now: number = Date.now()): string {
  if (ms == null || !Number.isFinite(ms) || ms <= 0) return "unknown";
  return relativeAge(String(Math.floor(ms / 1000)), now);
}

export function formatBytes(bytes: number | null): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes < 0) return "unknown";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 10 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

export function formatDurationSec(seconds: number | null): string {
  if (seconds == null || !Number.isFinite(seconds) || seconds <= 0) return "unknown";
  const total = Math.round(seconds);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const rest = total % 60;
  if (hours > 0) return minutes ? `${hours}h ${minutes}m` : `${hours}h`;
  if (minutes > 0) return rest ? `${minutes}m ${rest}s` : `${minutes}m`;
  return `${rest}s`;
}

/** Null means "the backend did not measure this", which renders as unknown. */
export function sizeReading(bytes: number | null): Reading<number> {
  return bytes != null && Number.isFinite(bytes)
    ? reading(bytes)
    : unavailable("the backend did not report an output size");
}

export function durationReading(seconds: number | null): Reading<number> {
  return seconds != null && Number.isFinite(seconds) && seconds > 0
    ? reading(seconds)
    : unavailable("the renderer did not report a duration");
}
