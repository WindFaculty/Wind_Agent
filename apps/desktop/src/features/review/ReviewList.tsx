import { useEffect } from "react";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { selectReviewSummaries, useReviewStore } from "../../state/reviewStore";
import { useSessionStore } from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { relativeTime } from "../workspace/sessionGroups";
import { groupReviewSummaries } from "./reviewGroups";
import { sourceLabel } from "./stateLabels";

export function ReviewList({ workspaceId }: { workspaceId: string }) {
  const summaries = useReviewStore((state) => selectReviewSummaries(state, workspaceId));
  const loading = useReviewStore((state) => state.loading[workspaceId] ?? false);
  const sessions = useWorkspaceStore((state) => state.workspaces[workspaceId]?.sessions);
  const records = useSessionStore((state) => state.sessions);
  const groups = groupReviewSummaries(summaries, sessions ?? [], records);
  const now = Date.now();

  useEffect(() => {
    try {
      void useReviewStore.getState().refresh(activeHost(), workspaceId).catch(() => {});
    } catch {
      // Host is not ready; AppShell refreshes after startup.
    }
  }, [workspaceId]);

  if (loading && summaries.length === 0) {
    return <p className="muted review-side-empty">{vi.review.loading}</p>;
  }
  if (summaries.length === 0) {
    return <p className="muted review-side-empty">{vi.review.empty}</p>;
  }

  return (
    <div className="review-side-list" data-testid="review-list">
      {groups.map((group) => (
        <section className="review-side-session" key={group.key || "unknown-session"}>
          <h4 className="review-side-session-title">{group.title}</h4>
          {group.turns.map((turn) => (
            <div className="review-side-turn" key={turn.key || "unknown-turn"}>
              <div className="review-side-turn-title" title={turn.title}>
                {turn.title}
              </div>
              <div className="review-side-turn-meta muted">
                {relativeTime(turn.createdMs, now)} · {turn.sources.join(", ")}
              </div>
              <div className="review-side-changesets">
                {turn.changesets.map((summary) => (
                  <button
                    key={summary.changeset_id}
                    type="button"
                    className="review-side-item"
                    data-testid="changeset-item"
                    data-changeset-id={summary.changeset_id}
                    onClick={() =>
                      useUiStore.getState().openReview({
                        workspaceId,
                        changesetId: summary.changeset_id,
                        ...(summary.turn_id === undefined ? {} : { turnId: summary.turn_id }),
                        ...(summary.session_id === undefined
                          ? {}
                          : { sessionId: summary.session_id }),
                      })
                    }
                  >
                    <span className="review-side-item-source">
                      {sourceLabel(summary.source)}
                    </span>
                    <span className="muted">
                      {vi.review.files(Number(summary.files))} ·{" "}
                      {vi.review.fileStats(Number(summary.added), Number(summary.removed))}
                    </span>
                  </button>
                ))}
              </div>
            </div>
          ))}
        </section>
      ))}
    </div>
  );
}
