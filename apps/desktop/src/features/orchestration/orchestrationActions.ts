import type {
  OrchDispatch,
  OrchRun,
  SessionItem,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { useWorkspaceStore } from "../../state/workspaceStore";

/** Actions available on a worker card for the current dispatch of a task. */
export function workerActions(
  dispatch: OrchDispatch,
  taskState: string,
  isCurrent: boolean,
): { stop: boolean; abandon: boolean; retry: boolean } {
  const terminalDispatch =
    dispatch.state === "completed" ||
    dispatch.state === "failed" ||
    dispatch.state === "circuit_broken";
  const workerState = dispatch.worker.state;
  const stop =
    !terminalDispatch &&
    workerState !== "stopping" &&
    (workerState === "starting" || workerState === "ready");
  const abandon = workerState === "start_unknown" || workerState === "stop_unknown";
  const retry = isCurrent && dispatch.state === "failed" && taskState === "ready";
  return { stop, abandon, retry };
}

export async function stopWorker(
  host: HostClient,
  dispatchId: string,
  requestId: string,
): Promise<OrchDispatch> {
  const result = await host.call("orch/worker.stop", {
    dispatch_id: dispatchId,
    request_id: requestId,
  });
  return result.dispatch;
}

export async function abandonWorker(
  host: HostClient,
  dispatchId: string,
  requestId: string,
): Promise<OrchDispatch> {
  const result = await host.call("orch/worker.abandon", {
    dispatch_id: dispatchId,
    request_id: requestId,
  });
  return result.dispatch;
}

export async function retryWorker(
  host: HostClient,
  dispatchId: string,
  requestId: string,
): Promise<OrchDispatch> {
  const result = await host.call("orch/worker.retry", {
    dispatch_id: dispatchId,
    request_id: requestId,
  });
  return result.dispatch;
}

export function orchestrationError(error: unknown): string {
  const code = error instanceof RpcCallError ? error.data?.code : undefined;
  switch (code) {
    case "lifecycle_conflict":
      return vi.orchestration.stateConflict;
    case "request_conflict":
      return vi.orchestration.requestConflict;
    case "stale_dispatch":
      return vi.orchestration.staleDispatch;
    case "policy_denied":
      return vi.orchestration.policyDenied;
    case "not_found":
      return vi.orchestration.notFound;
    default:
      return vi.orchestration.actionFailed;
  }
}

/** Errors after which the Run detail is stale and should be re-read. */
export function actionNeedsResync(error: unknown): boolean {
  const code = error instanceof RpcCallError ? error.data?.code : undefined;
  return code === "lifecycle_conflict" || code === "stale_dispatch" || code === "not_found";
}

export interface WorkspaceLike {
  sessions: { session_id: string }[];
}

/** Finds the workspace owning a coordinator session from the loaded lists. */
export function workspaceOfCoordinator(
  coordinatorSessionId: string,
  workspaces: Record<string, WorkspaceLike>,
  activeByWorkspace: Record<string, string | undefined>,
): string | undefined {
  for (const [workspaceId, entry] of Object.entries(workspaces)) {
    if (entry.sessions.some((session) => session.session_id === coordinatorSessionId)) {
      return workspaceId;
    }
  }
  for (const [workspaceId, active] of Object.entries(activeByWorkspace)) {
    if (active === coordinatorSessionId) return workspaceId;
  }
  return undefined;
}

/**
 * Workspace used for a Run's transcript tab, ChangeSet review and worker
 * token reads: the coordinator session's workspace, falling back to the
 * active workspace.
 */
export function resolveRunWorkspace(
  run: Pick<OrchRun, "coordinator_session_id">,
  activeWorkspaceId?: string,
): string {
  const state = useWorkspaceStore.getState();
  return (
    workspaceOfCoordinator(
      run.coordinator_session_id,
      state.workspaces,
      state.activeSessionByWorkspace,
    ) ??
    activeWorkspaceId ??
    state.activeWorkspaceId ??
    ""
  );
}

/**
 * Workspace filter for the Run list: by default only Runs whose coordinator
 * session belongs to `workspaceId` are shown; Runs whose coordinator session
 * is not in any loaded list stay visible (the list may be paged).
 */
export function runVisibleInWorkspace(
  run: Pick<OrchRun, "coordinator_session_id">,
  workspaceId: string | undefined,
  allWorkspaces: boolean,
): boolean {
  if (allWorkspaces || !workspaceId) return true;
  const state = useWorkspaceStore.getState();
  const owner = workspaceOfCoordinator(
    run.coordinator_session_id,
    state.workspaces,
    state.activeSessionByWorkspace,
  );
  return owner === undefined || owner === workspaceId;
}

export interface TokenSummary {
  input: number;
  output: number;
  calls: number;
}

/** Sums `model_call_finished` usage over transcript items (pure, testable). */
export function sumTokenUsage(items: SessionItem[]): TokenSummary {
  const summary: TokenSummary = { input: 0, output: 0, calls: 0 };
  for (const item of items) {
    const update = item.update;
    if (update.type !== "model_call_finished" || !update.usage) continue;
    summary.calls += 1;
    summary.input += update.usage.input_tokens;
    summary.output += update.usage.output_tokens;
  }
  return summary;
}

/** Reads the whole worker transcript (paged backwards) and sums its tokens. */
export async function loadWorkerTokens(
  host: HostClient,
  sessionId: string,
): Promise<TokenSummary> {
  const pages: SessionItem[][] = [];
  let before: number | undefined;
  for (;;) {
    const page = await host.call("session/load", {
      session_id: sessionId,
      limit: 500,
      ...(before === undefined ? {} : { before_seq: before }),
    });
    pages.push(page.items);
    if (!page.has_more_before) break;
    const first = page.items[0]?.seq;
    if (first === undefined || (before !== undefined && first >= before)) break;
    before = first;
  }
  return sumTokenUsage(pages.reverse().flat());
}

export function runTaskCounts(tasks: { state: string }[]): {
  done: number;
  total: number;
  active: number;
} {
  return {
    done: tasks.filter((task) => task.state === "completed").length,
    total: tasks.length,
    active: tasks.filter((task) => task.state === "dispatched").length,
  };
}
