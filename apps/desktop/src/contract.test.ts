import { expect, test } from "bun:test";
import {
  applyRuntimeEvent,
  isAppInfo,
  isCancelAck,
  isHealth,
  isRuntimeEvent,
  isSubmitApprovalResult,
  isTaskHandle,
  type TaskProjection,
} from "./contract";

test("accepts the versioned bridge response from either profile", () => {
  const base = { contractVersion: 1, version: "0.1.0", build: "release", bridge: "READY" };
  expect(isAppInfo({ ...base, profile: "production" })).toBe(true);
  expect(isAppInfo({ ...base, profile: "dev" })).toBe(true);
  expect(isAppInfo({ ...base, profile: "unknown" })).toBe(false);
  expect(isAppInfo({ ...base, contractVersion: 2 })).toBe(false);
});

test("requires handshake data for READY and a known code for degradation", () => {
  const base = {
    contractVersion: 1,
    probeVersion: null,
    handshakeMs: null,
    correlationId: null,
    errorCode: null,
  };
  expect(isHealth({ ...base, status: "STARTING" })).toBe(true);
  expect(isHealth({ ...base, status: "READY" })).toBe(false);
  expect(
    isHealth({
      ...base,
      status: "READY",
      probeVersion: "0.1.0",
      handshakeMs: 3,
      correlationId: "id",
    }),
  ).toBe(true);
  expect(
    isHealth({ ...base, status: "DEGRADED", errorCode: "PROBE_TIMEOUT", correlationId: "id" }),
  ).toBe(true);
  expect(
    isHealth({ ...base, status: "DEGRADED", errorCode: "UNRECOGNIZED", correlationId: "id" }),
  ).toBe(false);
});

test("validates G2 task handles, approvals, and monotonic runtime event projection", () => {
  expect(isTaskHandle({ taskId: "task-1", sessionId: "sess-1", state: "Queued" })).toBe(true);
  expect(isCancelAck({ taskId: "task-1", state: "Cancelled", idempotent: false })).toBe(true);
  expect(
    isSubmitApprovalResult({
      approvalId: "apr-1",
      taskId: "task-1",
      decision: "allow_once",
      accepted: true,
    }),
  ).toBe(true);

  const runningEvent = {
    eventType: "task_state_changed",
    eventId: "e-2",
    schemaVersion: 1,
    taskId: "task-1",
    sessionId: "sess-1",
    seqNo: 2,
    prevState: "Queued",
    nextState: "Running",
    errorCode: null,
    timestampUtc: "2026-12-07T00:00:00Z",
  };
  const staleEvent = {
    ...runningEvent,
    eventId: "e-1",
    seqNo: 1,
    nextState: "Queued",
  };
  expect(isRuntimeEvent(runningEvent)).toBe(true);

  const initial: TaskProjection = {
    taskId: "task-1",
    sessionId: "sess-1",
    state: "Queued",
    seqNo: 1,
    errorCode: null,
    outputText: "",
    cleanupMs: null,
    pendingApproval: null,
  };

  const afterRunning = applyRuntimeEvent(initial, runningEvent as never);
  expect(afterRunning?.state).toBe("Running");
  expect(afterRunning?.seqNo).toBe(2);

  // Stale lower seqNo event must be ignored.
  const afterStale = applyRuntimeEvent(afterRunning, staleEvent as never);
  expect(afterStale?.state).toBe("Running");
  expect(afterStale?.seqNo).toBe(2);
});
