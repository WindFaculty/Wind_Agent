import type { HostClient } from "../../ipc/host";
import { activeHost, selectSession } from "../../state/runtime";
import { useSessionStore } from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";

const interruptedCache = new Map<string, string | null>();
const MAX_SCAN_PAGES = 20;

/**
 * `session/list` has no turn state, so an interrupted last turn is discovered
 * by paging the event log. Capped to avoid reading a huge history twice.
 */
export async function findInterruptedTurn(
  host: HostClient,
  sessionId: string,
): Promise<string | null> {
  if (interruptedCache.has(sessionId)) return interruptedCache.get(sessionId) ?? null;
  let afterSeq: number | undefined;
  let lastTurnId: string | null = null;
  let lastState: string | null = null;
  for (let page = 0; page < MAX_SCAN_PAGES; page += 1) {
    const result = await host.call("session/load", {
      session_id: sessionId,
      limit: 500,
      ...(afterSeq === undefined ? {} : { after_seq: afterSeq }),
    });
    for (const item of result.items) {
      if (item.update.type === "turn_completed") {
        lastTurnId = item.update.turn_id;
        lastState = item.update.state;
      }
    }
    if (result.next_after_seq === undefined) break;
    afterSeq = result.next_after_seq;
  }
  const interrupted = lastState === "interrupted" ? lastTurnId : null;
  interruptedCache.set(sessionId, interrupted);
  return interrupted;
}

export async function scanInterruptedSessions(
  host: HostClient,
  sessionIds: string[],
): Promise<Record<string, string>> {
  const result: Record<string, string> = {};
  for (const sessionId of sessionIds) {
    try {
      const turnId = await findInterruptedTurn(host, sessionId);
      if (turnId) result[sessionId] = turnId;
    } catch {
      // A single unreadable session must not hide the rest of the list.
    }
  }
  return result;
}

export function clearInterruptedCache(sessionId?: string): void {
  if (sessionId) interruptedCache.delete(sessionId);
  else interruptedCache.clear();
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
  interruptedCache.delete(sessionId);
  useWorkspaceStore.getState().setActive(workspaceId);
  useWorkspaceStore.getState().setActiveSession(workspaceId, sessionId);
  useUiStore.getState().setView("workspace");
}

export async function resumeSession(
  workspaceId: string,
  sessionId: string,
  interruptedTurnId: string,
): Promise<void> {
  await resumeSessionOnHost(activeHost(), workspaceId, sessionId, interruptedTurnId);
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
  interruptedCache.delete(sessionId);
}

export async function refreshSessionList(workspaceId: string): Promise<void> {
  const result = await activeHost().call("session/list", { workspace_id: workspaceId });
  useWorkspaceStore.getState().setSessions(workspaceId, result.sessions);
}
