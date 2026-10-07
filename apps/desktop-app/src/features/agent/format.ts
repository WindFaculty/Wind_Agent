import { relativeAge } from "../../lib/format";
import type { AgentRuntimeState } from "../../shared/types/agent";
import { reading, unavailable, type Reading, type ToneName } from "../../shared/types/common";

/** Runtime state → tone, shared by badges, dots and the agent tree. */
export function runtimeTone(state: AgentRuntimeState): ToneName {
  switch (state) {
    case "RUNNING":
      return "ok";
    case "WAITING":
    case "PAUSED":
      return "warn";
    case "COMPLETED":
      return "info";
    case "FAILED":
      return "bad";
    default:
      return "neutral";
  }
}

/**
 * Session DTO timestamps are Unix milliseconds; `relativeAge` takes seconds.
 * Passing the raw millisecond value would saturate every row to `0s ago`.
 */
export function relativeAgeMs(ms: number, now: number = Date.now()): string {
  return relativeAge(String(Math.floor(ms / 1000)), now);
}

export function formatDuration(ms: number | null): string {
  if (ms == null || !Number.isFinite(ms) || ms < 0) return "unknown";
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  if (minutes < 60) return rest ? `${minutes}m ${rest}s` : `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  return `${hours}h ${minutes % 60}m`;
}

export function formatBytes(bytes: number | null): string {
  if (bytes == null || !Number.isFinite(bytes)) return "unknown";
  const units = ["B", "KB", "MB", "GB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 10 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

/** Deterministic clock text (`14:02:31`) — locale formatting would break tests. */
export function formatClock(ms: number): string {
  return new Date(ms).toTimeString().slice(0, 8);
}

/** Null telemetry becomes a `Reading` with a reason; it is never rendered as `0`. */
export function tokenReading(value: number | null, reason: string): Reading<number> {
  return value != null ? reading(value) : unavailable(reason);
}
