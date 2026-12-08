import { useEffect, useMemo, useRef, useState } from "react";
import type {
  ChangeSetSummary,
  ChangesetReviewParams,
  Hunk,
  ReviewConflict,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useReviewStore } from "../../state/reviewStore";
import { useUiStore } from "../../state/uiStore";
import { FileDiff } from "./FileDiff";
import { visibleWindow } from "./diff";
import { reviewStateLabel } from "./stateLabels";

const ROW_HEIGHT = 360;
const EMPTY_SUMMARIES: ChangeSetSummary[] = [];

function sourceLabel(source: string): string {
  switch (source) {
    case "agent":
      return vi.review.sourceAgent;
    case "subagent":
      return vi.review.sourceSubagent;
    case "external_agent":
      return vi.review.sourceExternal;
    case "user":
      return vi.review.sourceUser;
    case "revert":
      return vi.review.sourceRevert;
    default:
      return source;
  }
}

function formatTime(ms: number): string {
  return new Date(Number(ms)).toLocaleString("vi-VN");
}

export function ReviewView({ workspaceId }: { workspaceId: string }) {
  const summaries = useReviewStore(
    (state) => state.summaries[workspaceId] ?? EMPTY_SUMMARIES,
  );
  const loading = useReviewStore((state) => state.loading[workspaceId] ?? false);
  const error = useReviewStore((state) => state.error[workspaceId]);
  const target = useUiStore((state) => state.reviewTarget);
  const [selected, setSelected] = useState<string | null>(target?.changesetId ?? null);
  const [sideBySide, setSideBySide] = useState(true);
  const [conflicts, setConflicts] = useState<ReviewConflict[]>([]);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(600);
  const scrollRef = useRef<HTMLDivElement>(null);

  const detail = useReviewStore((state) => (selected ? state.details[selected] : undefined));
  const detailLoading = useReviewStore((state) =>
    selected ? (state.loadingDetails[selected] ?? false) : false,
  );

  useEffect(() => {
    try {
      void useReviewStore.getState().refresh(activeHost(), workspaceId).catch(() => {});
    } catch {
      // Runtime host is not ready yet.
    }
  }, [workspaceId]);

  useEffect(() => {
    if (target?.changesetId) setSelected(target.changesetId);
  }, [target?.changesetId]);

  useEffect(() => {
    if (summaries.length === 0) return;
    if (selected && summaries.some((summary) => summary.changeset_id === selected)) return;
    const preferred =
      (target?.turnId
        ? summaries.find((summary) => summary.turn_id === target.turnId)
        : undefined) ?? summaries[0];
    if (preferred) setSelected(preferred.changeset_id);
  }, [summaries, selected, target?.turnId]);

  useEffect(() => {
    if (!selected) return;
    if (useReviewStore.getState().details[selected]) return;
    try {
      void useReviewStore.getState().get(activeHost(), selected).catch(() => {});
    } catch {
      // Ignored until the host is ready.
    }
  }, [selected]);

  useEffect(() => {
    setConflicts([]);
    setMessage(null);
    setScrollTop(0);
    if (scrollRef.current) scrollRef.current.scrollTop = 0;
  }, [selected]);

  useEffect(() => {
    const node = scrollRef.current;
    if (!node) return;
    const measure = (): void => setViewportHeight(node.clientHeight || 600);
    measure();
    const observer =
      typeof ResizeObserver === "function" ? new ResizeObserver(measure) : null;
    observer?.observe(node);
    window.addEventListener("resize", measure);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, [selected]);

  const groups = useMemo(() => {
    const map = new Map<string, ChangeSetSummary[]>();
    for (const summary of summaries) {
      const key = summary.turn_id ?? "";
      const list = map.get(key);
      if (list) list.push(summary);
      else map.set(key, [summary]);
    }
    return [...map.entries()];
  }, [summaries]);

  async function review(params: ChangesetReviewParams) {
    setBusy(true);
    setMessage(null);
    try {
      const result = await useReviewStore.getState().review(activeHost(), workspaceId, params);
      setConflicts(result.conflicts);
      setMessage(result.conflicts.length > 0 ? vi.review.conflictList : vi.review.actionDone);
    } catch {
      setMessage(vi.review.reviewFailed);
    } finally {
      setBusy(false);
    }
  }

  function reviewChangeset(action: "keep" | "revert") {
    if (!selected) return;
    void review({ changeset_id: selected, scope: "all", targets: [], action });
  }

  function reviewTurn(turnId: string | undefined, action: "keep" | "revert") {
    if (!turnId) return;
    void review({ turn_id: turnId, scope: "all", targets: [], action });
  }

  const files = detail?.files ?? [];
  const visible = visibleWindow(files.length, ROW_HEIGHT, scrollTop, viewportHeight);

  return (
    <section className="review-view" aria-label={vi.review.ariaLabel} data-testid="review-view">
      <header className="page-header">
        <div>
          <h1>{vi.review.title}</h1>
          <p className="muted">{vi.review.lead}</p>
        </div>
        <button
          type="button"
          className="ghost small"
          onClick={() => {
            try {
              void useReviewStore.getState().refresh(activeHost(), workspaceId);
            } catch {
              // Host not ready.
            }
          }}
        >
          {vi.review.refresh}
        </button>
      </header>

      {error ? <p className="error-text">{vi.review.loadFailed}</p> : null}
      {message ? <p className="muted review-message">{message}</p> : null}

      <div className="review-layout">
        <aside className="review-list" aria-label={vi.review.title}>
          {loading && summaries.length === 0 ? (
            <p className="muted">{vi.review.loading}</p>
          ) : summaries.length === 0 ? (
            <p className="muted">{vi.review.empty}</p>
          ) : (
            groups.map(([turnId, list]) => (
              <section className="review-turn" key={turnId || "unknown"}>
                <header className="review-turn-header">
                  <strong>{turnId ? vi.review.turn(turnId) : vi.review.unknownTurn}</strong>
                  <span className="turn-actions">
                    <button
                      type="button"
                      className="ghost small"
                      onClick={() => reviewTurn(turnId || undefined, "keep")}
                      disabled={busy || !turnId}
                    >
                      {vi.review.keepTurn}
                    </button>
                    <button
                      type="button"
                      className="ghost small danger"
                      onClick={() => reviewTurn(turnId || undefined, "revert")}
                      disabled={busy || !turnId}
                    >
                      {vi.review.revertTurn}
                    </button>
                  </span>
                </header>
                <ul>
                  {list.map((summary) => (
                    <li key={summary.changeset_id}>
                      <button
                        type="button"
                        className={`review-item${selected === summary.changeset_id ? " is-active" : ""}`}
                        data-testid="changeset-item"
                        data-changeset-id={summary.changeset_id}
                        onClick={() => setSelected(summary.changeset_id)}
                      >
                        <span className="review-item-id">{summary.changeset_id}</span>
                        <span className="muted">{sourceLabel(summary.source)}</span>
                        <span className={`badge review-state-${summary.review_state}`}>
                          {reviewStateLabel(summary.review_state)}
                        </span>
                        <span className="muted">
                          {vi.review.files(Number(summary.files))} ·{" "}
                          {vi.review.fileStats(Number(summary.added), Number(summary.removed))}
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              </section>
            ))
          )}
        </aside>

        <main className="review-detail">
          {!selected ? (
            <p className="empty-state">{vi.review.selectionHint}</p>
          ) : (
            <>
              <header className="review-detail-header">
                <div>
                  <h2>{selected}</h2>
                  <p className="muted">
                    {detail
                      ? `${sourceLabel(detail.source)} · ${formatTime(detail.created_ms)}`
                      : null}
                  </p>
                </div>
                <span className="review-detail-actions">
                  <button
                    type="button"
                    className="ghost small"
                    onClick={() => setSideBySide((value) => !value)}
                  >
                    {sideBySide ? vi.review.inline : vi.review.sideBySide}
                  </button>
                  <button
                    type="button"
                    className="ghost small"
                    data-testid="review-keep"
                    onClick={() => reviewChangeset("keep")}
                    disabled={busy}
                  >
                    {vi.review.keepAll}
                  </button>
                  <button
                    type="button"
                    className="ghost small danger"
                    data-testid="review-revert"
                    onClick={() => reviewChangeset("revert")}
                    disabled={busy}
                  >
                    {vi.review.revertAll}
                  </button>
                </span>
              </header>

              <section className="audit-panel" aria-label={vi.review.auditTitle}>
                <h3>{vi.review.auditTitle}</h3>
                <dl>
                  <dt>{vi.review.auditSource}</dt>
                  <dd>{detail ? sourceLabel(detail.source) : vi.review.auditUnavailable}</dd>
                  <dt>{vi.review.auditSession}</dt>
                  <dd>{detail?.session_id ?? vi.review.auditUnavailable}</dd>
                  <dt>{vi.review.auditTurn}</dt>
                  <dd>{detail?.turn_id ?? vi.review.auditUnavailable}</dd>
                  <dt>{vi.review.auditToolCall}</dt>
                  <dd>{detail?.tool_call_id ?? vi.review.auditUnavailable}</dd>
                  <dt>{vi.review.auditCreated}</dt>
                  <dd>
                    {detail ? formatTime(detail.created_ms) : vi.review.auditUnavailable}
                  </dd>
                  <dt>{vi.review.auditModel}</dt>
                  <dd>
                    {detail?.model_ref
                      ? vi.chat.callBadge(detail.model_ref.provider_id, detail.model_ref.model_id)
                      : vi.review.auditUnavailable}
                  </dd>
                  <dt>{vi.review.auditStatus}</dt>
                  <dd>{detail ? detail.status : vi.review.auditUnavailable}</dd>
                  <dt>{vi.review.auditReviewState}</dt>
                  <dd>
                    {detail
                      ? reviewStateLabel(detail.review_state)
                      : vi.review.auditUnavailable}
                  </dd>
                  <dt>{vi.review.auditWorkspace}</dt>
                  <dd>{detail?.workspace_id ?? vi.review.auditUnavailable}</dd>
                </dl>
              </section>

              {conflicts.length > 0 ? (
                <div className="banner banner-warn" role="alert">
                  <strong>{vi.review.conflictList}</strong>
                  <ul className="conflict-list">
                    {conflicts.map((conflict, index) => (
                      <li key={`${conflict.path}-${conflict.hunk_id ?? index}`}>
                        {conflict.path}: {conflict.reason}
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}

              {detailLoading && !detail ? (
                <p className="muted">{vi.review.detailLoading}</p>
              ) : files.length === 0 ? (
                <p className="empty-state">{vi.review.empty}</p>
              ) : (
                <div
                  className="diff-scroll"
                  ref={scrollRef}
                  onScroll={(event) => setScrollTop(event.currentTarget.scrollTop)}
                >
                  <div
                    className="diff-virtual"
                    style={{ height: files.length * ROW_HEIGHT }}
                  >
                    {files.slice(visible.start, visible.end).map((file, offset) => (
                      <div
                        key={file.path}
                        className="diff-row"
                        style={{
                          top: (visible.start + offset) * ROW_HEIGHT,
                          height: ROW_HEIGHT,
                        }}
                      >
                        <FileDiff
                          workspaceId={workspaceId}
                          file={file}
                          sideBySide={sideBySide}
                          conflicts={conflicts}
                          busy={busy}
                          onKeepFile={() =>
                            void review({
                              changeset_id: selected,
                              scope: "file",
                              targets: [file.path],
                              action: "keep",
                            })
                          }
                          onRevertFile={() =>
                            void review({
                              changeset_id: selected,
                              scope: "file",
                              targets: [file.path],
                              action: "revert",
                            })
                          }
                          onKeepHunk={(hunk: Hunk) =>
                            void review({
                              changeset_id: selected,
                              scope: "hunk",
                              targets: [hunk.hunk_id],
                              action: "keep",
                            })
                          }
                          onRevertHunk={(hunk: Hunk) =>
                            void review({
                              changeset_id: selected,
                              scope: "hunk",
                              targets: [hunk.hunk_id],
                              action: "revert",
                            })
                          }
                        />
                      </div>
                    ))}
                  </div>
                </div>
              )}
            </>
          )}
        </main>
      </div>
    </section>
  );
}
