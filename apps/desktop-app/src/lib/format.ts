/**
 * Presentation constants and the formatting the old `ui/` files defined as
 * globals (`ui/core.js:14-19, 77-86, 123-125`). They move here verbatim: the
 * wording is part of what the tests assert on, so changing it is a product
 * change, not a refactor.
 */
import { REQUIRED_DEPENDENCIES } from "../bindings";
import type { DependencyReport } from "../bindings";

/** `ui/core.js:14` — the floor of the poll interval. */
export const POLL_MIN = 1500;
/** `ui/core.js:15` — the ceiling the backoff saturates at. */
export const POLL_MAX = 10000;
/** `ui/core.js:16` — the idle host beat, used only when nothing is open. */
export const HEALTH_EVERY = 5000;
/** `ui/core.js:17` — how many host log lines a diagnostic bundle shows. */
export const LOG_TAIL_LINES = 50;
/** `ui/core.js:18`. */
export const TERMINAL_STATES = ["COMPLETED", "FAILED", "CANCELLED", "ARCHIVED"] as const;

/** `ui/core.js:123` — the one helper that keeps `undefined` off the screen. */
export function orUnknown(value: unknown): string {
  return value == null ? "unknown" : String(value);
}

/** `ui/core.js:77-86`. */
export function badgeClass(state: string): string {
  if (["READY", "COMPLETED", "PASSED", "ACTIVE", "Healthy"].includes(state)) return "ok";
  if (
    ["ERROR", "FAILED", "CANCELLED", "NEEDS_RECONCILIATION", "Unavailable"].includes(state)
  ) {
    return "bad";
  }
  if (
    ["OFFLINE", "EMPTY", "QUEUED", "RUNNING", "PAUSED", "Detected", "Degraded"].includes(state)
  ) {
    return "warn";
  }
  return "";
}

/**
 * `ui/render.js:43-51`. `0 required missing` is never allowed to be the only
 * thing on screen when a required tool is absent, so the names follow.
 */
export function dependencySummary(report: DependencyReport | null): string {
  const statuses = report?.statuses ?? [];
  const detected = statuses.filter((item) => item.detected).length;
  const missing = statuses.filter(
    (item) => !item.detected && REQUIRED_DEPENDENCIES.includes(item.id),
  );
  const summary = `${detected}/${statuses.length} tools detected (${missing.length} required missing)`;
  return missing.length ? `${summary}: ${missing.map((item) => item.name).join(", ")}` : summary;
}

/** `ui/panels.js:127`. */
export function listText(items: string[] | null | undefined): string {
  return items && items.length ? items.join(", ") : "none reported";
}

/** `ui/render.js:153`. The one string the ported view test pins. */
export function turnSummary(task: {
  turn_rows?: unknown[];
  tasks: number | null;
  agent_rows?: unknown[];
}): string {
  const turnRows = task.turn_rows ?? [];
  const agentRows = task.agent_rows ?? [];
  return `Host task rows: ${turnRows.length} turn(s), ${orUnknown(task.tasks)} task(s), ${agentRows.length} agent(s).`;
}

/** `ui/render.js:202` — the run view shows the last 80 events, not all of them. */
export const EVENT_TAIL = 80;

// ---------------------------------------------------------------------------
// Router tab
// ---------------------------------------------------------------------------

/**
 * `12.4M` / `8.7M` / `62.3%` / `$0.028`.
 *
 * `null` renders as `unknown`, never as `0`. Every number the metrics bar shows
 * comes from `UsageTotals`, where `null` means "the host reported UNKNOWN for
 * every row" (`usage.rs:24`) -- a `0.0%` there would claim a measurement that
 * was never taken.
 */
export function compact(value: number | null, suffix = ""): string {
  if (value == null || !Number.isFinite(value)) return "unknown";
  const abs = Math.abs(value);
  if (abs >= 1e9) return `${trim(value / 1e9)}B${suffix}`;
  if (abs >= 1e6) return `${trim(value / 1e6)}M${suffix}`;
  if (abs >= 1e3) return `${trim(value / 1e3)}K${suffix}`;
  return `${trim(value)}${suffix}`;
}

/** One decimal below 10, none above: `62.3`, `100`, `0.18`. */
function trim(value: number): string {
  const rounded = Math.abs(value) >= 10 ? Math.round(value) : Math.round(value * 10) / 10;
  return String(rounded);
}

/**
 * Cache-hit share: `cache_read_tokens / (input_tokens + cache_read_tokens)`.
 *
 * Null when either input is unknown, and null when the denominator is `0` --
 * a host with no usage at all has a cache-hit rate of *unknown*, not of `0%`.
 * There is no cache-hit counter in the repo; this is derived from the two
 * durable token columns, which is the only thing that can be derived honestly.
 */
export function cacheHitRatio(usage: {
  input_tokens: number | null;
  cache_read_tokens: number | null;
}): number | null {
  const { input_tokens, cache_read_tokens } = usage;
  if (input_tokens == null || cache_read_tokens == null) return null;
  const denominator = input_tokens + cache_read_tokens;
  if (denominator <= 0) return null;
  return (cache_read_tokens / denominator) * 100;
}

/**
 * Mean cost per request: `cost_usd / requests`.
 *
 * Null when cost is unknown or when no request has been recorded, so a fresh
 * install reads `unknown` rather than `$0.000`.
 */
export function costPerRequest(usage: { cost_usd: number | null; requests: number }): number | null {
  const { cost_usd, requests } = usage;
  if (cost_usd == null || requests <= 0) return null;
  return cost_usd / requests;
}

/**
 * Failed-request share: `request_errors / model_requests_total`.
 *
 * The gateway counters are process-local (`GatewayMetrics` is a set of
 * `AtomicU64`), so they reset when the host restarts. Null when either counter
 * is missing rather than a `0.00%` that would read as "no errors ever".
 */
export function errorRate(errors: number | null, total: number | null): number | null {
  if (errors == null || total == null || total <= 0) return null;
  return (errors / total) * 100;
}

/**
 * "2m ago" / "12m ago" / "3h ago".
 *
 * Accepts both timestamp spellings the host uses: an ISO-8601 string
 * (`TaskSummaryView.created_at`) and a bare Unix-seconds string, which is what
 * `utc_timestamp` in the desktop core writes. Unparseable input returns
 * `unknown` rather than `NaN ago`.
 */
export function relativeAge(stamp: string, now: number = Date.now()): string {
  const asNumber = Number(stamp);
  const millis = Number.isFinite(asNumber) && stamp.trim() !== ""
    ? asNumber * 1000
    : Date.parse(stamp);
  if (!Number.isFinite(millis)) return "unknown";
  const seconds = Math.max(0, Math.round((now - millis) / 1000));
  if (seconds < 60) return `${seconds}s ago`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  return `${Math.round(hours / 24)}d ago`;
}

/** The first `count` models, comma-joined, for a card's preview line. */
export function modelPreview(models: string[], count = 3): string {
  if (models.length === 0) return "no models reported";
  const shown = models.slice(0, count).join(", ");
  return models.length > count ? `${shown}, …` : shown;
}
