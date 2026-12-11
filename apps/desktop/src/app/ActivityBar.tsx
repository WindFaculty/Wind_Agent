import {
  Cpu,
  CalendarClock,
  Files,
  GitPullRequest,
  Globe,
  MessagesSquare,
  Settings,
} from "lucide-react";
import { vi } from "../i18n/vi";
import { useReviewStore } from "../state/reviewStore";
import { useManagerStore } from "../state/managerStore";
import { useUiStore, type ActivityView } from "../state/uiStore";

const ITEMS: { view: ActivityView; label: string; icon: typeof Files }[] = [
  { view: "explorer", label: vi.shell.activity.explorer, icon: Files },
  { view: "sessions", label: vi.shell.activity.sessions, icon: MessagesSquare },
  { view: "review", label: vi.shell.activity.review, icon: GitPullRequest },
  { view: "browser", label: vi.shell.activity.browser, icon: Globe },
  { view: "manager", label: vi.manager.title, icon: CalendarClock },
];

const BOTTOM_ITEMS: { view: ActivityView; label: string; icon: typeof Files }[] = [
  { view: "models", label: vi.shell.activity.models, icon: Cpu },
  { view: "settings", label: vi.shell.activity.settings, icon: Settings },
];

export function ActivityBar({ workspaceId }: { workspaceId?: string }) {
  const activity = useUiStore((state) => state.activity);
  const sideVisible = useUiStore((state) => state.sideVisible);
  const reviewCount = useReviewStore(
    (state) => (workspaceId ? state.summaries[workspaceId]?.length ?? 0 : 0),
  );
  const pendingCount = useManagerStore((state) => state.pendingCount);

  function select(view: ActivityView) {
    const store = useUiStore.getState();
    if (view === "models") {
      store.setActivity("models");
      store.openModelsTab();
      return;
    }
    if (view === "settings") {
      store.setActivity("settings");
      store.openSettingsTab();
      return;
    }
    if (store.activity === view && store.sideVisible) {
      store.setSideVisible(false);
      return;
    }
    store.showActivity(view);
  }

  return <ActivityBarView activity={activity} sideVisible={sideVisible} hasWorkspace={!!workspaceId}
    reviewCount={reviewCount} pendingCount={pendingCount} onSelect={select} />;
}

export function ActivityBarView({ activity, sideVisible, hasWorkspace, reviewCount, pendingCount, onSelect }: {
  activity: ActivityView; sideVisible: boolean; hasWorkspace: boolean;
  reviewCount: number; pendingCount: number; onSelect: (view: ActivityView) => void;
}) {
  function button(item: { view: ActivityView; label: string; icon: typeof Files }) {
    const Icon = item.icon;
    const active = activity === item.view && (sideVisible || item.view === "models" || item.view === "settings");
    const approvalBadge = item.view === "manager" && pendingCount > 0;
    const label = approvalBadge ? `${item.label} · ${vi.manager.badge(pendingCount)}` : item.label;
    return (
      <button
        key={item.view}
        type="button"
        className={`activity-button${active ? " is-active" : ""}`}
        data-testid={`activity-${item.view}`}
        aria-label={label}
        aria-pressed={active}
        title={label}
        onClick={() => onSelect(item.view)}
      >
        <Icon size={20} aria-hidden="true" />
        {item.view === "review" && reviewCount > 0 ? (
          <span className="activity-badge" aria-label={vi.review.badgeLabel(reviewCount)}>
            {vi.review.badge(reviewCount)}
          </span>
        ) : null}
        {approvalBadge ? <span className="activity-badge" aria-hidden="true">{pendingCount}</span> : null}
      </button>
    );
  }

  return (
    <nav className="activity-bar" aria-label={vi.shell.activityLabel} data-testid="activity-bar">
      {ITEMS.filter((item) => hasWorkspace || item.view === "manager").map(button)}
      <span className="activity-spacer" />
      {hasWorkspace ? BOTTOM_ITEMS.map(button) : null}
    </nav>
  );
}
