import { useEffect, useRef, useState } from "react";
import { vi } from "../../i18n/vi";
import { useSessionStore } from "../../state/sessionStore";
import { isSessionTabVisible, useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";

interface ToastEntry {
  requestId: string;
  category: string;
  sessionId: string;
}

/**
 * In-app toast only when the requesting session tab is not visible. Clicking
 * it opens the session and focuses the inline permission card.
 */
export function PermissionToast({ workspaceId }: { workspaceId: string }) {
  const sessions = useSessionStore((state) => state.sessions);
  const groups = useUiStore((state) => state.groups);
  const workspaceSessions = useWorkspaceStore(
    (state) => state.workspaces[workspaceId]?.sessions ?? [],
  );
  const [toasts, setToasts] = useState<ToastEntry[]>([]);
  const notified = useRef(new Set<string>());

  useEffect(() => {
    const known = new Set(workspaceSessions.map((session) => session.session_id));
    setToasts((current) => {
      const active = new Set<string>();
      const next = [...current];
      for (const [sessionId, record] of Object.entries(sessions)) {
        if (!known.has(sessionId)) continue;
        for (const [requestId, pending] of Object.entries(record.permissions)) {
          active.add(requestId);
          if (notified.current.has(requestId)) continue;
          notified.current.add(requestId);
          if (isSessionTabVisible(groups, sessionId)) continue;
          next.push({
            requestId,
            sessionId,
            category: vi.permissions.categories[pending.request.category],
          });
        }
      }
      return next.filter((toast) => {
        if (!active.has(toast.requestId)) {
          notified.current.delete(toast.requestId);
          return false;
        }
        return true;
      });
    });
  }, [sessions, groups, workspaceSessions]);

  if (toasts.length === 0) return null;

  function focusCard(toast: ToastEntry) {
    useUiStore.getState().openSessionTab(workspaceId, toast.sessionId);
    useWorkspaceStore.getState().setActiveSession(workspaceId, toast.sessionId);
    const focus = (): void => {
      const card = document.getElementById(`permission-${toast.requestId}`);
      card?.scrollIntoView({ block: "center" });
      const button = card?.querySelector("button");
      if (button instanceof HTMLElement) button.focus();
      else card?.focus();
    };
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(focus);
    else setTimeout(focus, 0);
    setToasts((current) => current.filter((entry) => entry.requestId !== toast.requestId));
  }

  return (
    <div className="permission-toasts" role="status" aria-live="polite" data-testid="permission-toast">
      {toasts.map((toast) => (
        <button
          key={toast.requestId}
          type="button"
          className="permission-toast"
          onClick={() => focusCard(toast)}
        >
          <strong>{vi.permissions.toastTitle}</strong>
          <span>{toast.category}</span>
          <span className="muted">{vi.permissions.toastHint}</span>
        </button>
      ))}
    </div>
  );
}
