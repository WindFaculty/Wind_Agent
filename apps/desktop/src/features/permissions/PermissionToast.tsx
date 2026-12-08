import { useEffect, useRef, useState } from "react";
import { vi } from "../../i18n/vi";
import { useSessionStore } from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";

interface ToastEntry {
  requestId: string;
  category: string;
}

/**
 * In-app toast for permission requests that arrive while the window is not
 * focused. Clicking it switches to the chat and focuses the inline card.
 */
export function PermissionToast({ workspaceId }: { workspaceId: string }) {
  const sessionId = useWorkspaceStore(
    (state) => state.activeSessionByWorkspace[workspaceId],
  );
  const permissions = useSessionStore((state) =>
    sessionId ? state.sessions[sessionId]?.permissions : undefined,
  );
  const [toasts, setToasts] = useState<ToastEntry[]>([]);
  const notified = useRef(new Set<string>());

  useEffect(() => {
    if (!permissions) return;
    const active = new Set(Object.keys(permissions));
    for (const requestId of active) {
      if (notified.current.has(requestId)) continue;
      notified.current.add(requestId);
      if (typeof document !== "undefined" && document.hasFocus()) continue;
      const pending = permissions[requestId];
      if (!pending) continue;
      setToasts((current) =>
        current.some((toast) => toast.requestId === requestId)
          ? current
          : [
              ...current,
              {
                requestId,
                category: vi.permissions.categories[pending.request.category],
              },
            ],
      );
    }
    setToasts((current) =>
      current.filter((toast) => {
        if (!active.has(toast.requestId)) {
          notified.current.delete(toast.requestId);
          return false;
        }
        return true;
      }),
    );
  }, [permissions]);

  if (!sessionId || toasts.length === 0) return null;

  function focusCard(requestId: string) {
    if (!sessionId) return;
    useUiStore.getState().openSessionTab(workspaceId, sessionId);
    useWorkspaceStore.getState().setActiveSession(workspaceId, sessionId);
    const focus = (): void => {
      const card = document.getElementById(`permission-${requestId}`);
      card?.scrollIntoView({ block: "center" });
      const button = card?.querySelector("button");
      if (button instanceof HTMLElement) button.focus();
      else card?.focus();
    };
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(focus);
    else setTimeout(focus, 0);
    setToasts((current) => current.filter((toast) => toast.requestId !== requestId));
  }

  return (
    <div className="permission-toasts" role="status" aria-live="polite" data-testid="permission-toast">
      {toasts.map((toast) => (
        <button
          key={toast.requestId}
          type="button"
          className="permission-toast"
          onClick={() => focusCard(toast.requestId)}
        >
          <strong>{vi.permissions.toastTitle}</strong>
          <span>{toast.category}</span>
          <span className="muted">{vi.permissions.toastHint}</span>
        </button>
      ))}
    </div>
  );
}
