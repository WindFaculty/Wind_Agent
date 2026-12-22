import {
  Boxes,
  Cpu,
  Server,
  CalendarClock,
  Files,
  GitBranch,
  GitPullRequest,
  Globe,
  MessagesSquare,
  Network,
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
  { view: "git", label: vi.git.title, icon: GitBranch },
  { view: "browser", label: vi.shell.activity.browser, icon: Globe },
  { view: "manager", label: vi.manager.title, icon: CalendarClock },
  { view: "vm", label: vi.shell.activity.vm, icon: Boxes },
  { view: "codegraph", label: vi.codegraph.title, icon: Network },
];

const BOTTOM_ITEMS: { view: ActivityView; label: string; icon: typeof Files }[] = [
  { view: "models", label: vi.shell.activity.models, icon: Cpu },
  { view: "providers", label: vi.shell.activity.providers, icon: Server },
  { view: "settings", label: vi.shell.activity.settings, icon: Settings },
];

export function ActivityBar({ workspaceId, visible }: { workspaceId?: string; visible?: boolean }) {
  const activity = useUiStore((state) => state.activity);
  const sideVisible = useUiStore((state) => visible ?? state.sideVisible);
  const reviewCount = useReviewStore(
    (state) => (workspaceId ? state.summaries[workspaceId]?.length ?? 0 : 0),
  );
  const pendingCount = useManagerStore((state) => state.pendingCount);

  function select(view: ActivityView) {
    const store = useUiStore.getState();
    if (view === "git") {
      store.openGitTab();
      return;
    }
    if (view === "models") {
      store.openModelsTab();
      return;
    }
    if (view === "codegraph") {
      store.openCodegraphTab();
      return;
    }
    if (view === "providers") {
      store.openProvidersTab();
      return;
    }
    if (view === "settings") {
      store.setActivity("settings");
      store.openSettingsTab();
      return;
    }
    if (store.activity === view && sideVisible) {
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
    const active = activity === item.view && (sideVisible || BOTTOM_ITEMS.includes(item));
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
        <span className="activity-label" aria-hidden="true">
          {item.view === "browser" || item.view === "models" || item.view === "manager"
            ? vi.shell.compactLabels[item.view] : item.label}
        </span>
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
