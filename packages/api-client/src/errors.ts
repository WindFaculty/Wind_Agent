import type { ApiError as ApiErrorData, ErrorCode, ErrorDetails } from "./generated/types";

/** Every failure of a call, whether the host answered it or the client gave up. */
export class ApiError extends Error {
  readonly code: ErrorCode;
  readonly retryable: boolean;
  readonly retry_after_ms: number | undefined;
  readonly details: ErrorDetails | undefined;

  constructor(data: ApiErrorData) {
    super(data.message);
    this.name = "ApiError";
    this.code = data.code;
    this.retryable = data.retryable;
    this.retry_after_ms = data.retry_after_ms;
    this.details = data.details;
  }
}

export function isApiError(error: unknown, code?: ErrorCode): error is ApiError {
  return error instanceof ApiError && (code === undefined || error.code === code);
}

/** The connection ended while the call was on the wire and the call is not sent again. */
export class ConnectionLost extends ApiError {
  constructor() {
    super({ code: "service_unavailable", message: "Mất kết nối tới host.", retryable: true });
  }
}

export const unavailable = (message: string): ApiError =>
  new ApiError({ code: "service_unavailable", message, retryable: true });

export const timedOut = (): ApiError =>
  new ApiError({ code: "timeout", message: "Quá thời gian chờ host trả lời.", retryable: true });

export const cancelled = (message = "Yêu cầu đã bị hủy."): ApiError =>
  new ApiError({ code: "cancelled", message, retryable: false });
