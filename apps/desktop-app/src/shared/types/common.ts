/**
 * Cross-feature contract primitives.
 *
 * Three things live here and nothing else:
 *
 * - `Reading<T>`: a value the backend may or may not be able to produce.
 *   The honesty rule of this codebase is that a missing measurement renders as
 *   "unknown (reason)", never as `0`. `Reading` is that rule in the type system.
 * - `AppError`: the one error shape every transport throws (`code` decides the
 *   page state: OFFLINE vs UNAVAILABLE vs ERROR vs PERMISSION_REQUIRED).
 * - `PagePhase`: the ten global UX states from `wind_agent_v1.md` section 17.
 */

export type Reading<T> =
  | { available: true; value: T }
  | { available: false; reason: string };

export function reading<T>(value: T): Reading<T> {
  return { available: true, value };
}

export function unavailable(reason: string): Reading<never> {
  return { available: false, reason };
}

/** Null when the backend could not produce the value; callers render the reason. */
export function readingValue<T>(value: Reading<T>): T | null {
  return value.available ? value.value : null;
}

export type PagePhase =
  | "INITIAL"
  | "LOADING"
  | "READY"
  | "EMPTY"
  | "PARTIAL"
  | "OFFLINE"
  | "DEGRADED"
  | "ERROR"
  | "PERMISSION_REQUIRED"
  | "UNAVAILABLE";

export type AppErrorCode =
  | "OFFLINE"
  | "UNAVAILABLE"
  | "DEGRADED"
  | "PERMISSION_REQUIRED"
  | "NOT_CONFIGURED"
  | "NOT_FOUND"
  | "CONFLICT"
  | "INVALID"
  | "TIMEOUT"
  | "CANCELLED"
  | "RATE_LIMITED"
  | "INTERNAL";

export interface AppErrorPayload {
  code: AppErrorCode;
  message: string;
  detail?: string;
  hint?: string;
  retryable: boolean;
}

export class AppError extends Error implements AppErrorPayload {
  readonly code: AppErrorCode;
  readonly detail?: string;
  readonly hint?: string;
  readonly retryable: boolean;

  constructor(payload: AppErrorPayload) {
    super(payload.message);
    this.name = "AppError";
    this.code = payload.code;
    this.detail = payload.detail;
    this.hint = payload.hint;
    this.retryable = payload.retryable;
  }
}

/** True when a failure means "nothing is listening", not "the request was bad". */
export function isConnectivityError(error: unknown): boolean {
  return error instanceof AppError && (error.code === "OFFLINE" || error.code === "UNAVAILABLE");
}

export function toAppError(error: unknown): AppError {
  if (error instanceof AppError) return error;
  if (error instanceof Error) {
    return new AppError({ code: "INTERNAL", message: error.message, retryable: true });
  }
  return new AppError({ code: "INTERNAL", message: String(error), retryable: true });
}

export type ToneName = "neutral" | "accent" | "info" | "ok" | "warn" | "bad";

/** One point on a time series. `t` is Unix milliseconds. */
export interface ChartPoint {
  t: number;
  v: number;
}

export interface Series {
  id: string;
  label: string;
  points: ChartPoint[];
  tone?: ToneName;
}

export interface KeyValue {
  key: string;
  label: string;
  value: string;
  mono?: boolean;
  tone?: ToneName;
}

export type SortDirection = "asc" | "desc";

export interface PageInfo {
  total: number;
  hasMore: boolean;
}
