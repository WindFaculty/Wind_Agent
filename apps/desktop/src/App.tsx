import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import {
  applyRuntimeEvent,
  isAppInfo,
  isCancelAck,
  isHealth,
  isRuntimeEvent,
  isSubmitApprovalResult,
  isTaskHandle,
} from "./contract";
import type {
  AppInfo,
  ApprovalDecision,
  Health,
  Status,
  TaskProjection,
} from "./contract";

function StatusValue({ status }: { status: Status }) {
  return (
    <span className="status" data-status={status}>
      {status}
    </span>
  );
}

export default function App() {
  const [app, setApp] = useState<AppInfo | null>(null);
  const [health, setHealth] = useState<Health | null>(null);
  const [failed, setFailed] = useState(false);
  const [pending, setPending] = useState(true);
  const [request, setRequest] = useState(0);

  const [sessionId] = useState(() => `sess-${crypto.randomUUID()}`);
  const [workspaceId, setWorkspaceId] = useState("default");
  const [goalPrompt, setGoalPrompt] = useState("Summarize workspace status");
  const [task, setTask] = useState<TaskProjection | null>(null);
  const [taskError, setTaskError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    let active = true;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const timeout = setTimeout(() => finishWithError(), 5_000);

    function finishWithError() {
      if (!active) return;
      active = false;
      clearTimeout(retry);
      clearTimeout(timeout);
      setApp(null);
      setHealth(null);
      setFailed(true);
      setPending(false);
    }

    async function refresh() {
      try {
        const [info, probe] = await Promise.all([
          invoke<unknown>("get_app_info"),
          invoke<unknown>("health_check"),
        ]);
        if (!active) return;
        if (!isAppInfo(info) || !isHealth(probe)) throw new Error("Invalid IPC contract");
        setApp(info);
        setFailed(false);
        setHealth(probe);
        if (probe.status === "STARTING") {
          retry = setTimeout(() => void refresh(), 150);
          return;
        }
        clearTimeout(timeout);
        setPending(false);
      } catch {
        finishWithError();
      }
    }

    void refresh();
    return () => {
      active = false;
      clearTimeout(retry);
      clearTimeout(timeout);
    };
  }, [request]);

  useEffect(() => {
    let disposed = false;
    let unlistenFn: (() => void) | undefined;

    void listen<unknown>("windagent://runtime-event", (message) => {
      if (disposed || !isRuntimeEvent(message.payload)) return;
      const evt = message.payload;
      setTask((current) => applyRuntimeEvent(current, evt));
    }).then((fn) => {
      if (disposed) fn();
      else unlistenFn = fn;
    });

    return () => {
      disposed = true;
      if (unlistenFn) unlistenFn();
    };
  }, []);

  async function handleStartTask() {
    setTaskError(null);
    setSubmitting(true);
    try {
      const response = await invoke<unknown>("start_task", {
        req: {
          sessionId,
          goalPrompt,
          workspaceId,
          clientRequestId: `req-${crypto.randomUUID()}`,
        },
      });
      if (!isTaskHandle(response)) {
        throw new Error("Invalid task handle");
      }
      setTask({
        taskId: response.taskId,
        sessionId: response.sessionId,
        state: response.state,
        seqNo: 1,
        errorCode: null,
        outputText: "",
        cleanupMs: null,
        pendingApproval: null,
      });
    } catch (error) {
      setTaskError(error instanceof Error ? error.message : String(error));
    } finally {
      setSubmitting(false);
    }
  }

  async function handleCancelTask() {
    if (!task) return;
    setTaskError(null);
    try {
      const ack = await invoke<unknown>("cancel_task", {
        req: { taskId: task.taskId, reason: "user_requested" },
      });
      if (!isCancelAck(ack)) {
        throw new Error("Invalid cancel acknowledgement");
      }
      setTask((current) =>
        current && current.taskId === ack.taskId ? { ...current, state: ack.state } : current,
      );
    } catch (error) {
      setTaskError(error instanceof Error ? error.message : String(error));
    }
  }

  async function handleApproval(decision: ApprovalDecision) {
    if (!task?.pendingApproval) return;
    setTaskError(null);
    try {
      const result = await invoke<unknown>("submit_approval", {
        req: {
          approvalId: task.pendingApproval.approvalId,
          decision,
        },
      });
      if (!isSubmitApprovalResult(result)) {
        throw new Error("Invalid approval result");
      }
      setTask((current) =>
        current && current.pendingApproval?.approvalId === result.approvalId
          ? { ...current, pendingApproval: null }
          : current,
      );
    } catch (error) {
      setTaskError(error instanceof Error ? error.message : String(error));
    }
  }

  const isTaskActive =
    task !== null &&
    (task.state === "Queued" ||
      task.state === "Running" ||
      task.state === "CancelRequested" ||
      task.state === "CancelAcknowledged");

  return (
    <main>
      <h1>WindAgent</h1>
      <dl aria-live="polite">
        <dt>Version / build</dt>
        <dd>{app ? `${app.version} / ${app.build}` : "—"}</dd>
        <dt>Profile</dt>
        <dd>{app?.profile ?? "—"}</dd>
        <dt>Rust bridge</dt>
        <dd>
          <StatusValue status={app?.bridge ?? (failed ? "DEGRADED" : "STARTING")} />
        </dd>
        <dt>Runtime probe</dt>
        <dd>
          <StatusValue status={health?.status ?? (failed ? "STOPPED" : "STARTING")} />
        </dd>
        <dt>Probe version</dt>
        <dd>{health?.probeVersion ?? "—"}</dd>
        <dt>Handshake</dt>
        <dd>{health?.handshakeMs == null ? "—" : `${health.handshakeMs} ms`}</dd>
        {(failed || health?.errorCode) && (
          <>
            <dt>Error</dt>
            <dd>{health?.errorCode ?? "BRIDGE_UNAVAILABLE"}</dd>
          </>
        )}
        {health?.errorCode && (
          <>
            <dt>Correlation ID</dt>
            <dd>{health.correlationId}</dd>
          </>
        )}
      </dl>
      <button
        disabled={pending}
        onClick={() => {
          setHealth(null);
          setPending(true);
          setRequest((current) => current + 1);
        }}
      >
        {pending ? "Checking…" : "Check health"}
      </button>

      <section className="task-panel" aria-labelledby="task-runner-heading">
        <h2 id="task-runner-heading">Runtime Task Execution (G2)</h2>
        <div className="field-row">
          <label htmlFor="workspace-id">Workspace ID</label>
          <input
            id="workspace-id"
            value={workspaceId}
            onChange={(event) => setWorkspaceId(event.target.value)}
            disabled={submitting || isTaskActive}
          />
        </div>
        <div className="field-row">
          <label htmlFor="goal-prompt">Goal prompt</label>
          <textarea
            id="goal-prompt"
            rows={3}
            value={goalPrompt}
            onChange={(event) => setGoalPrompt(event.target.value)}
            disabled={submitting || isTaskActive}
          />
        </div>
        <div className="actions">
          <button
            disabled={submitting || isTaskActive || health?.status !== "READY"}
            onClick={() => void handleStartTask()}
          >
            {submitting ? "Starting…" : "Start task"}
          </button>
          <button disabled={!task} onClick={() => void handleCancelTask()}>
            Cancel task
          </button>
        </div>

        {taskError && (
          <p className="error-banner" role="alert">
            Error: {taskError}
          </p>
        )}

        {task && (
          <div className="task-status">
            <dl>
              <dt>Task ID</dt>
              <dd>{task.taskId}</dd>
              <dt>State</dt>
              <dd>
                {task.state} (seq {task.seqNo})
              </dd>
              {task.errorCode && (
                <>
                  <dt>Task error</dt>
                  <dd>{task.errorCode}</dd>
                </>
              )}
              {task.cleanupMs !== null && (
                <>
                  <dt>Cleanup</dt>
                  <dd>{task.cleanupMs} ms</dd>
                </>
              )}
            </dl>

            {task.pendingApproval && (
              <div className="approval-card" role="region" aria-label="Approval requested">
                <strong>Approval requested: {task.pendingApproval.toolId}</strong>
                <p>
                  Risk tier: <code>{task.pendingApproval.riskTier}</code> · Expires:{" "}
                  {task.pendingApproval.expiresMs} ms
                </p>
                <p>{task.pendingApproval.targetSummary}</p>
                <p>Scope: {task.pendingApproval.scopePaths.join(", ")}</p>
                <div className="actions">
                  <button onClick={() => void handleApproval("allow_once")}>Allow once</button>
                  <button onClick={() => void handleApproval("deny")}>Deny</button>
                </div>
              </div>
            )}

            {task.outputText && <pre className="stream-output">{task.outputText}</pre>}
          </div>
        )}
      </section>
    </main>
  );
}
