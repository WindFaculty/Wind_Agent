import { lazy, Suspense, useEffect } from "react";
import { vi } from "../i18n/vi";
import { PermissionToast } from "../features/permissions/PermissionToast";
import { HistoryView } from "../features/history/HistoryView";
import { ModelsView } from "../features/models/ModelsView";
import { SettingsView } from "../features/settings/SettingsView";
import { activeHost } from "../state/runtime";
import { useReviewStore } from "../state/reviewStore";
import { useUiStore, type AppView } from "../state/uiStore";
import { useWorkspaceStore } from "../state/workspaceStore";
import { WorkspaceView } from "./WorkspaceView";

// Monaco lives behind this chunk; nothing always-loaded imports it.
const ReviewView = lazy(() =>
  import("../features/review/ReviewView").then((module) => ({ default: module.ReviewView })),
);

const NAV: { view: AppView; label: string; needsWorkspace: boolean }[] = [
  { view: "workspace", label: vi.nav.workspace, needsWorkspace: true },
  { view: "review", label: vi.nav.review, needsWorkspace: true },
  { view: "history", label: vi.nav.history, needsWorkspace: true },
  { view: "models", label: vi.nav.models, needsWorkspace: false },
  { view: "settings", label: vi.nav.settings, needsWorkspace: false },
];

export function AppShell() {
  const view = useUiStore((state) => state.view);
  const workspaceId = useWorkspaceStore(
    (state) => state.activeWorkspaceId ?? state.order[0],
  );
  const workspaceName = useWorkspaceStore((state) =>
    workspaceId ? state.workspaces[workspaceId]?.name : undefined,
  );
  const reviewCount = useReviewStore((state) =>
    workspaceId ? (state.summaries[workspaceId]?.length ?? 0) : 0,
  );

  useEffect(() => {
    if (!workspaceId) return;
    try {
      void useReviewStore.getState().refresh(activeHost(), workspaceId).catch(() => {});
    } catch {
      // Host not ready yet; runtime will refresh after the turn event.
    }
  }, [workspaceId]);

  function open(viewToOpen: AppView) {
    useUiStore.getState().setView(viewToOpen);
  }

  return (
    <div className="app-shell" data-testid="app-shell">
      <header className="app-nav">
        <span className="app-brand">{vi.app.title}</span>
        <nav className="app-nav-links" aria-label={vi.nav.ariaLabel}>
          {NAV.map((item) => (
            <button
              key={item.view}
              type="button"
              className={`nav-link${view === item.view ? " is-active" : ""}`}
              data-testid={`nav-${item.view}`}
              aria-current={view === item.view ? "page" : undefined}
              disabled={item.needsWorkspace && !workspaceId}
              onClick={() => open(item.view)}
            >
              {item.label}
              {item.view === "review" && reviewCount > 0 ? (
                <span className="nav-badge" aria-label={vi.review.badgeLabel(reviewCount)}>
                  {vi.review.badge(reviewCount)}
                </span>
              ) : null}
            </button>
          ))}
        </nav>
        {workspaceName ? <span className="app-nav-workspace">{workspaceName}</span> : null}
      </header>
      <div className="app-main">
        {/* Kept mounted so open Monaco models receive agent/revert ChangeSets. */}
        <div className="app-view" hidden={view !== "workspace"}>
          <WorkspaceView />
        </div>
        {view === "review" ? (
          workspaceId ? (
            <Suspense fallback={<p className="empty-state">{vi.common.loading}</p>}>
              <ReviewView workspaceId={workspaceId} />
            </Suspense>
          ) : (
            <p className="empty-state">{vi.workspace.noSessions}</p>
          )
        ) : null}
        {view === "history" && workspaceId ? <HistoryView workspaceId={workspaceId} /> : null}
        {view === "models" ? <ModelsView /> : null}
        {view === "settings" ? <SettingsView /> : null}
      </div>
      {workspaceId ? <PermissionToast workspaceId={workspaceId} /> : null}
    </div>
  );
}
