const statuses = ["STARTING", "READY", "DEGRADED", "STOPPED"] as const;
const errors = [
  "PROBE_MISSING",
  "PROBE_SPAWN_FAILED",
  "PROBE_TIMEOUT",
  "PROBE_DISCONNECTED",
  "INVALID_RESPONSE",
  "VERSION_MISMATCH",
  "BRIDGE_UNAVAILABLE",
  "POLICY_DENIED",
  "APPROVAL_REQUIRED",
  "PATH_OUT_OF_SCOPE",
  "SECRET_REDACTED",
  "BUDGET_EXCEEDED",
  "CLEANUP_TIMEOUT",
] as const;

const taskStates = [
  "Queued",
  "Running",
  "CancelRequested",
  "CancelAcknowledged",
  "Cancelled",
  "FailedCleanup",
  "Completed",
  "Failed",
  "Interrupted",
] as const;

const cancelStates = [
  "CancelRequested",
  "CancelAcknowledged",
  "Cancelled",
  "FailedCleanup",
] as const;

const approvalDecisions = ["allow_once", "deny"] as const;
const riskTiers = ["read_scoped", "write_scoped", "process", "external"] as const;

export type Status = (typeof statuses)[number];
export type ErrorCode = (typeof errors)[number];
export type TaskState = (typeof taskStates)[number];
export type CancelState = (typeof cancelStates)[number];
export type ApprovalDecision = (typeof approvalDecisions)[number];
export type RiskTier = (typeof riskTiers)[number];

export interface AppInfo {
  contractVersion: 1;
  version: string;
  build: string;
  profile: "dev" | "production";
  bridge: "READY";
}

export interface Health {
  contractVersion: 1;
  status: Status;
  probeVersion: string | null;
  handshakeMs: number | null;
  errorCode: ErrorCode | null;
  correlationId: string | null;
}

export interface TaskHandle {
  taskId: string;
  sessionId: string;
  state: TaskState;
}

export interface CancelAck {
  taskId: string;
  state: TaskState;
  idempotent: boolean;
}

export interface SubmitApprovalResult {
  approvalId: string;
  taskId: string;
  decision: ApprovalDecision;
  accepted: boolean;
}

export interface TokenUsage {
  promptTokens: number;
  completionTokens: number;
  totalTokens: number;
}

export type RuntimeEvent =
  | {
      eventType: "task_state_changed";
      eventId: string;
      schemaVersion: number;
      taskId: string;
      sessionId: string;
      seqNo: number;
      prevState: TaskState;
      nextState: TaskState;
      errorCode?: ErrorCode | null;
      timestampUtc: string;
    }
  | {
      eventType: "task_cancel_acknowledged";
      eventId: string;
      taskId: string;
      cancelState: CancelState;
      cleanupMs: number;
    }
  | {
      eventType: "approval_requested";
      approvalId: string;
      taskId: string;
      toolId: string;
      riskTier: RiskTier;
      targetSummary: string;
      scopePaths: string[];
      expiresMs: number;
    }
  | {
      eventType: "model_stream_chunk";
      taskId: string;
      turnId: string;
      chunkIndex: number;
      deltaText: string;
      usage?: TokenUsage | null;
      isFinal: boolean;
    };

export interface PendingApproval {
  approvalId: string;
  taskId: string;
  toolId: string;
  riskTier: RiskTier;
  targetSummary: string;
  scopePaths: string[];
  expiresMs: number;
}

export interface TaskProjection {
  taskId: string;
  sessionId: string;
  state: TaskState;
  seqNo: number;
  errorCode: ErrorCode | null;
  outputText: string;
  cleanupMs: number | null;
  pendingApproval: PendingApproval | null;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.length > 0;
}

export function isAppInfo(value: unknown): value is AppInfo {
  return (
    isRecord(value) &&
    value.contractVersion === 1 &&
    typeof value.version === "string" &&
    typeof value.build === "string" &&
    (value.profile === "dev" || value.profile === "production") &&
    value.bridge === "READY"
  );
}

export function isHealth(value: unknown): value is Health {
  if (
    !isRecord(value) ||
    value.contractVersion !== 1 ||
    !statuses.some((status) => value.status === status) ||
    !(value.probeVersion === null || typeof value.probeVersion === "string") ||
    !(value.correlationId === null || typeof value.correlationId === "string")
  ) {
    return false;
  }
  if (value.status === "READY") {
    return (
      typeof value.probeVersion === "string" &&
      value.probeVersion.length > 0 &&
      typeof value.handshakeMs === "number" &&
      Number.isSafeInteger(value.handshakeMs) &&
      value.handshakeMs >= 0 &&
      value.errorCode === null &&
      typeof value.correlationId === "string"
    );
  }
  return (
    value.handshakeMs === null &&
    value.probeVersion === null &&
    (value.status === "DEGRADED"
      ? errors.some((error) => value.errorCode === error) && typeof value.correlationId === "string"
      : value.errorCode === null)
  );
}

export function isTaskHandle(value: unknown): value is TaskHandle {
  return (
    isRecord(value) &&
    isNonEmptyString(value.taskId) &&
    isNonEmptyString(value.sessionId) &&
    taskStates.some((state) => value.state === state)
  );
}

export function isCancelAck(value: unknown): value is CancelAck {
  return (
    isRecord(value) &&
    isNonEmptyString(value.taskId) &&
    taskStates.some((state) => value.state === state) &&
    typeof value.idempotent === "boolean"
  );
}

export function isSubmitApprovalResult(value: unknown): value is SubmitApprovalResult {
  return (
    isRecord(value) &&
    isNonEmptyString(value.approvalId) &&
    isNonEmptyString(value.taskId) &&
    approvalDecisions.some((decision) => value.decision === decision) &&
    typeof value.accepted === "boolean"
  );
}

export function isRuntimeEvent(value: unknown): value is RuntimeEvent {
  if (!isRecord(value) || typeof value.eventType !== "string") {
    return false;
  }
  switch (value.eventType) {
    case "task_state_changed":
      return (
        isNonEmptyString(value.eventId) &&
        typeof value.schemaVersion === "number" &&
        isNonEmptyString(value.taskId) &&
        isNonEmptyString(value.sessionId) &&
        typeof value.seqNo === "number" &&
        Number.isSafeInteger(value.seqNo) &&
        value.seqNo >= 1 &&
        taskStates.some((s) => value.prevState === s) &&
        taskStates.some((s) => value.nextState === s) &&
        (value.errorCode === undefined ||
          value.errorCode === null ||
          errors.some((e) => value.errorCode === e)) &&
        isNonEmptyString(value.timestampUtc)
      );
    case "task_cancel_acknowledged":
      return (
        isNonEmptyString(value.eventId) &&
        isNonEmptyString(value.taskId) &&
        cancelStates.some((s) => value.cancelState === s) &&
        typeof value.cleanupMs === "number" &&
        value.cleanupMs >= 0
      );
    case "approval_requested":
      return (
        isNonEmptyString(value.approvalId) &&
        isNonEmptyString(value.taskId) &&
        isNonEmptyString(value.toolId) &&
        riskTiers.some((tier) => value.riskTier === tier) &&
        typeof value.targetSummary === "string" &&
        Array.isArray(value.scopePaths) &&
        value.scopePaths.every((item) => typeof item === "string") &&
        typeof value.expiresMs === "number" &&
        value.expiresMs > 0
      );
    case "model_stream_chunk":
      return (
        isNonEmptyString(value.taskId) &&
        isNonEmptyString(value.turnId) &&
        typeof value.chunkIndex === "number" &&
        Number.isSafeInteger(value.chunkIndex) &&
        value.chunkIndex >= 0 &&
        typeof value.deltaText === "string" &&
        typeof value.isFinal === "boolean"
      );
    default:
      return false;
  }
}

export function applyRuntimeEvent(
  current: TaskProjection | null,
  event: RuntimeEvent,
): TaskProjection | null {
  if (!current || current.taskId !== event.taskId) {
    return current;
  }

  switch (event.eventType) {
    case "task_state_changed": {
      if (event.seqNo <= current.seqNo) {
        return current;
      }
      return {
        ...current,
        state: event.nextState,
        seqNo: event.seqNo,
        errorCode: event.errorCode ?? null,
        pendingApproval:
          event.nextState === "Cancelled" ||
          event.nextState === "Completed" ||
          event.nextState === "Failed" ||
          event.nextState === "FailedCleanup"
            ? null
            : current.pendingApproval,
      };
    }
    case "task_cancel_acknowledged":
      return {
        ...current,
        cleanupMs: event.cleanupMs,
      };
    case "approval_requested":
      return {
        ...current,
        pendingApproval: {
          approvalId: event.approvalId,
          taskId: event.taskId,
          toolId: event.toolId,
          riskTier: event.riskTier,
          targetSummary: event.targetSummary,
          scopePaths: event.scopePaths,
          expiresMs: event.expiresMs,
        },
      };
    case "model_stream_chunk":
      return {
        ...current,
        outputText: current.outputText + event.deltaText,
      };
  }
}
