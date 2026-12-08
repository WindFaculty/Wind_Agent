import {
  Cpu,
  Files,
  GitPullRequest,
  Globe,
  MessagesSquare,
  Settings,
} from "lucide-react";
import { vi } from "../i18n/vi";
import { useReviewStore } from "../state/reviewStore";
import { useUiStore, type ActivityView } from "../state/uiStore";

const ITEMS: { view: ActivityView; label: string; icon: typeof Files }[] = [
  { view: "explorer", label: vi.shell.activity.explorer, icon: Files },
  { view: "sessions", label: vi.shell.activity.sessions, icon: MessagesSquare },
  { view: "review", label: vi.shell.activity.review, icon: GitPullRequest },
  { view: "browser", label: vi.shell.activity.browser, icon: Globe },
];

const BOTTOM_ITEMS: { view: ActivityView; label: string; icon: typeof Files }[] = [
  { view: "models", label: vi.shell.activity.models, icon: Cpu },
  { view: "settings", label: vi.shell.activity.settings, icon: Settings },
];

export function ActivityBar({ workspaceId }: { workspaceId: string }) {
  const activity = useUiStore((state) => state.activity);
  const sideVisible = useUiStore((state) => state.sideVisible);
  const reviewCount = useReviewStore(
    (state) => state.summaries[workspaceId]?.length ?? 0,
  );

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

  function button(item: { view: ActivityView; label: string; icon: typeof Files }) {
    const Icon = item.icon;
    const active = activity === item.view && (sideVisible || item.view === "models" || item.view === "settings");
    return (
      <button
        key={item.view}
        type="button"
        className={`activity-button${active ? " is-active" : ""}`}
        data-testid={`activity-${item.view}`}
        aria-label={item.label}
        aria-pressed={active}
        title={item.label}
        onClick={() => select(item.view)}
      >
        <Icon size={20} aria-hidden="true" />
        {item.view === "review" && reviewCount > 0 ? (
          <span className="activity-badge" aria-label={vi.review.badgeLabel(reviewCount)}>
            {vi.review.badge(reviewCount)}
          </span>
        ) : null}
      </button>
    );
  }

  return (
    <nav className="activity-bar" aria-label={vi.shell.activityLabel} data-testid="activity-bar">
      {ITEMS.map(button)}
      <span className="activity-spacer" />
      {BOTTOM_ITEMS.map(button)}
    </nav>
  );
}
