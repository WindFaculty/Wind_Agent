import type { ApiError, ErrorCode, ErrorDetails } from "../generated/types";

const RETRYABLE: ReadonlySet<ErrorCode> = new Set([
  "file_locked",
  "workspace_busy",
  "provider_rate_limited",
  "provider_overloaded",
  "timeout",
  "service_unavailable",
]);

export function apiError(code: ErrorCode, message: string, details?: ErrorDetails): ApiError {
  return { code, message, retryable: RETRYABLE.has(code), ...(details && { details }) };
}

export class MockError extends Error {
  constructor(readonly data: ApiError) {
    super(data.message);
  }
}

export function fail(code: ErrorCode, message: string, details?: ErrorDetails): never {
  throw new MockError(apiError(code, message, details));
}

export function invalid(field: string, message: string): never {
  return fail("invalid_params", message, { field });
}
