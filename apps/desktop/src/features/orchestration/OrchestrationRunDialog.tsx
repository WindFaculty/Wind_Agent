import { useEffect, useMemo, useRef, useState } from "react";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { selectSession } from "../../state/runtime";
import { useOrchestrationStore } from "../../state/orchestrationStore";
import { useUiStore } from "../../state/uiStore";
import { ModalDialog } from "../extensions/ModalDialog";
import { managerTime } from "../manager/managerQuery";
import { coordinatorDecisions } from "../attention/attentionModel";
import { cardStatusLabel, cardStatusTone, parseCardStatus } from "./cardStatus";
import { sortTasks } from "./dagLayout";
import { RunTimeline } from "./RunTimeline";
import {
  runStateLabel,
  runSummaryState,
  runTone,
  sortDispatches,
  taskStateLabel,
  taskTone,
} from "./labels";
import {
  abandonWorker,
  actionNeedsResync,
  orchestrationError,
  retryWorker,
  stopWorker,
} from "./orchestrationActions";
import { TaskGraph } from "./TaskGraph";
import { WorkerCard } from "./WorkerCard";

export function OrchestrationRunDialog({
  host,
  runId,
  workspaceId,
  onClose,
}: {
  host: HostClient;
  runId: string;
  workspaceId: string;
  onClose: () => void;
}) {
  const strings = vi.orchestration;
  const detail = useOrchestrationStore((state) =>
    state.detailRunId === runId ? state.detail : undefined,
  );
  const detailLoading = useOrchestrationStore((state) => state.detailLoading);
  const detailFailed = useOrchestrationStore((state) => state.detailFailed);
  const [selectedTaskId, setSelectedTaskId] = useState<string>();
  const [busyId, setBusyId] = useState<string>();
  const [messages, setMessages] = useState<Record<string, { text: string; error: boolean }>>({});
  const [dialogMessage, setDialogMessage] = useState<{ text: string; error: boolean }>();
  const requestIds = useRef(new Map<string, string>());

  useEffect(() => {
    void useOrchestrationStore.getState().openRun(host, runId);
    return () => {
      useOrchestrationStore.getState().closeRun();
    };
  }, [host, runId]);

  const tasks = useMemo(
    () => (detail ? sortTasks(Object.values(detail.tasks)) : []),
    [detail],
  );
  const decisions = useMemo(
    () =>
      detail
        ? coordinatorDecisions({
            [detail.run.id]: {
              run: detail.run,
              tasks: detail.tasks,
              dispatches: detail.dispatches,
              gates: detail.gates,
              messages: detail.messages,
            },
          })
        : [],
    [detail],
  );

  useEffect(() => {
    if (!detail) return;
    if (selectedTaskId && detail.tasks[selectedTaskId]) return;
    const preferred =
      tasks.find((task) => task.state === "dispatched" || task.state === "ready") ?? tasks[0];
    if (preferred) setSelectedTaskId(preferred.id);
  }, [detail, selectedTaskId, tasks]);

  const selectedTask = detail && selectedTaskId ? detail.tasks[selectedTaskId] : undefined;
  const selectedCard = parseCardStatus(selectedTask?.note);
  const taskDispatches = useMemo(
    () =>
      detail && selectedTaskId
        ? sortDispatches(
            Object.values(detail.dispatches).filter(
              (dispatch) => dispatch.task_id === selectedTaskId,
            ),
          )
        : [],
    [detail, selectedTaskId],
  );
  const currentDispatchId = taskDispatches.at(-1)?.id;
  const pendingGates =
    detail && selectedTaskId
      ? Object.values(detail.gates).filter(
          (gate) => gate.task_id === selectedTaskId && gate.state === "pending",
        )
      : [];

  function requestIdFor(key: string): string {
    const existing = requestIds.current.get(key);
    if (existing) return existing;
    const created = crypto.randomUUID();
    requestIds.current.set(key, created);
    return created;
  }

  async function runAction(action: "stop" | "abandon" | "retry", dispatchId: string) {
    if (busyId) return;
    const key = `${action}:${dispatchId}`;
    const requestId = requestIdFor(key);
    setBusyId(dispatchId);
    setMessages((current) => {
      const next = { ...current };
      delete next[dispatchId];
      return next;
    });
    try {
      if (action === "stop") await stopWorker(host, dispatchId, requestId);
      else if (action === "abandon") await abandonWorker(host, dispatchId, requestId);
      else await retryWorker(host, dispatchId, requestId);
      requestIds.current.delete(key);
      const text =
        action === "stop"
          ? strings.stopDone
          : action === "abandon"
            ? strings.abandonDone
            : strings.retryDone;
      setMessages((current) => ({ ...current, [dispatchId]: { text, error: false } }));
      void useOrchestrationStore.getState().resync(host, runId);
    } catch (error) {
      if (error instanceof RpcCallError) requestIds.current.delete(key);
      setMessages((current) => ({
        ...current,
        [dispatchId]: { text: orchestrationError(error), error: true },
      }));
      if (actionNeedsResync(error)) void useOrchestrationStore.getState().resync(host, runId);
    } finally {
      setBusyId(undefined);
    }
  }

  async function openTranscript(sessionId: string) {
    setDialogMessage(undefined);
    try {
      await selectSession(workspaceId, sessionId);
      onClose();
    } catch {
      setDialogMessage({ text: strings.transcriptUnavailable, error: true });
    }
  }

  async function openCoordinator(sessionId: string) {
    setDialogMessage(undefined);
    try {
      await selectSession(workspaceId, sessionId);
      onClose();
    } catch {
      setDialogMessage({ text: vi.sessions.loadFailed, error: true });
    }
  }

  function openChangeSet(changesetId: string) {
    useUiStore.getState().openReview({ workspaceId, changesetId });
    onClose();
  }

  return (
    <ModalDialog
      title={strings.title}
      onClose={onClose}
      className="ext-dialog manager-wide-dialog orch-dialog"
      testId="orch-run-dialog"
    >
      <div className="orch-dialog-body">
        {detailFailed && !detail ? (
          <div>
            <p role="alert" className="error-text">
              {strings.loadFailed(strings.runs)}
            </p>
            <button
              type="button"
              className="small"
              onClick={() => void useOrchestrationStore.getState().openRun(host, runId)}
            >
              {strings.reload}
            </button>
          </div>
        ) : null}
        {!detail ? (
          detailFailed ? null : <p role="status">{vi.common.loading}</p>
        ) : (
          <>
            <header className="orch-run-header">
              <h4>{detail.run.objective}</h4>
              <span className={`orch-badge orch-badge-${runTone(runSummaryState(detail))}`}>
                {runStateLabel(detail)}
              </span>
              <span className="muted">{managerTime(detail.run.updated_ms)}</span>
              <button
                type="button"
                className="small"
                onClick={() => void openCoordinator(detail.run.coordinator_session_id)}
              >
                {strings.openCoordinator}
              </button>
              <button type="button" className="small" onClick={onClose}>
                {strings.close}
              </button>
            </header>
            {detailFailed ? (
              <div>
                <p role="alert" className="error-text">
                  {strings.loadFailed(strings.runs)}
                </p>
                <button
                  type="button"
                  className="small"
                  onClick={() => void useOrchestrationStore.getState().resync(host, runId)}
                >
                  {strings.reload}
                </button>
              </div>
            ) : null}
            {dialogMessage ? (
              <p
                className={dialogMessage.error ? "error-text" : undefined}
                role={dialogMessage.error ? "alert" : "status"}
              >
                {dialogMessage.text}
              </p>
            ) : null}
            <TaskGraph
              tasks={tasks}
              selectedTaskId={selectedTaskId}
              onSelect={setSelectedTaskId}
            />
            <RunTimeline decisions={decisions} />
            {selectedTask ? (
              <section className="orch-task-detail" aria-label={strings.selectedTask}>
                <h4>
                  {selectedTask.title}{" "}
                  <span
                    className={`orch-badge orch-badge-${taskTone(selectedTask.state)}`}
                  >
                    {taskStateLabel(selectedTask.state)}
                  </span>
                </h4>
                <p className="orch-spec">{selectedTask.spec}</p>
                {selectedTask.deps.length > 0 ? (
                  <p>
                    <span className="muted">{strings.deps}: </span>
                    {selectedTask.deps.map((dep) => (
                      <button
                        key={dep}
                        type="button"
                        className="small"
                        onClick={() => setSelectedTaskId(dep)}
                      >
                        {detail.tasks[dep]?.title ?? dep}
                      </button>
                    ))}
                  </p>
                ) : null}
                <p>
                  <span className="muted">{strings.note}: </span>
                  {selectedCard.status ? (
                    <span
                      className={`orch-badge orch-badge-${cardStatusTone(selectedCard.status)} orch-card-status`}
                    >
                      {cardStatusLabel(selectedCard.status)}
                    </span>
                  ) : null}
                  {selectedCard.status && selectedCard.text ? " · " : null}
                  {selectedCard.text || (selectedCard.status ? null : strings.noNote)}
                </p>
                {selectedTask.result ? (
                  <p>
                    <span className="muted">{strings.result}: </span>
                    {selectedTask.result}
                  </p>
                ) : null}
                {pendingGates.map((gate) => (
                  <p key={gate.id} role="status">
                    {strings.gatePending(gate.question)}
                  </p>
                ))}
                {taskDispatches.length === 0 ? (
                  <p className="muted">{strings.noWorkers}</p>
                ) : (
                  taskDispatches.map((dispatch) => (
                    <WorkerCard
                      key={dispatch.id}
                      dispatch={dispatch}
                      task={selectedTask}
                      current={dispatch.id === currentDispatchId}
                      host={host}
                      busy={busyId !== undefined || detailLoading}
                      message={messages[dispatch.id]}
                      onAction={(action, dispatchId) => void runAction(action, dispatchId)}
                      onTranscript={(sessionId) => void openTranscript(sessionId)}
                      onChangeSet={openChangeSet}
                    />
                  ))
                )}
              </section>
            ) : (
              <p className="muted">{strings.noSelection}</p>
            )}
          </>
        )}
      </div>
    </ModalDialog>
  );
}
