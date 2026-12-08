import type { SessionSummary } from "../../generated/protocol";
import type { HostClient } from "../../ipc/host";
import { activeHost, selectSession } from "../../state/runtime";
import { useSessionStore } from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";

/** Resolves the interrupted turn id on demand; the badge comes from session/list. */
export async function resolveInterruptedTurn(
  host: HostClient,
  sessionId: string,
): Promise<string> {
  const page = await host.call("session/load", {
    session_id: sessionId,
    limit: 500,
  });
  let lastTurnId: string | null = null;
  let lastState: string | null = null;
  for (const item of page.items) {
    if (item.update.type === "turn_completed") {
      lastTurnId = item.update.turn_id;
      lastState = item.update.state;
    }
  }
  if (lastState !== "interrupted" || lastTurnId === null) {
    throw new Error("Không tìm thấy lượt gián đoạn.");
  }
  return lastTurnId;
}

export async function resumeSessionOnHost(
  host: HostClient,
  workspaceId: string,
  sessionId: string,
  interruptedTurnId: string,
): Promise<void> {
  await host.call("session/resume", {
    session_id: sessionId,
    interrupted_turn_id: interruptedTurnId,
  });
  useWorkspaceStore.getState().setActive(workspaceId);
  useWorkspaceStore.getState().setActiveSession(workspaceId, sessionId);
  useUiStore.getState().openSessionTab(workspaceId, sessionId);
}

export async function resumeSession(workspaceId: string, sessionId: string): Promise<void> {
  const host = activeHost();
  const interruptedTurnId = await resolveInterruptedTurn(host, sessionId);
  await resumeSessionOnHost(host, workspaceId, sessionId, interruptedTurnId);
  await selectSession(workspaceId, sessionId);
}

export async function renameHistorySession(
  workspaceId: string,
  sessionId: string,
  title: string,
): Promise<void> {
  const trimmed = title.trim();
  if (trimmed.length === 0) return;
  await activeHost().call("session/rename", { session_id: sessionId, title: trimmed });
  useWorkspaceStore.getState().renameSession(workspaceId, sessionId, trimmed);
}

export async function deleteHistorySession(
  workspaceId: string,
  sessionId: string,
): Promise<void> {
  await activeHost().call("session/delete", { session_id: sessionId });
  useSessionStore.getState().forget(sessionId);
  useWorkspaceStore.getState().removeSession(workspaceId, sessionId);
  useUiStore.getState().closeSessionTab(workspaceId, sessionId);
}

export async function searchSessionsOnHost(
  host: HostClient,
  workspaceId: string,
  query?: string,
): Promise<SessionSummary[]> {
  const trimmed = query?.trim() ?? "";
  const result = await host.call("session/list", {
    workspace_id: workspaceId,
    ...(trimmed.length === 0 ? {} : { query: trimmed }),
  });
  return result.sessions;
}

export function searchSessions(
  workspaceId: string,
  query?: string,
): Promise<SessionSummary[]> {
  return searchSessionsOnHost(activeHost(), workspaceId, query);
}
