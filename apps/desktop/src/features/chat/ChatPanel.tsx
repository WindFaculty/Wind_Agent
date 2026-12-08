import { useEffect, useRef, useState } from "react";
import type { ContentBlock } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { loadMoreHistory, retryTurn, selectSession } from "../../state/runtime";
import {
  changesetsForTurn,
  useSessionStore,
  type ChatItemState,
  type PendingPermission,
  type TurnRecord,
} from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { PermissionCard } from "../permissions/PermissionCard";
import { Composer } from "./Composer";
import { Markdown } from "./Markdown";
import { SubagentCard } from "./SubagentCard";
import { TodoList } from "./TodoList";
import { ToolCallCard } from "./ToolCallCard";

function UserContent({ content }: { content: ContentBlock[] }) {
  return (
    <div className="user-content">
      {content.map((block, index) =>
        block.type === "text" ? (
          <p className="user-text" key={index}>
            {block.text}
          </p>
        ) : (
          <div className="file-chip" key={index}>
            {vi.chat.fileAttachment(
              block.path,
              block.range?.start_line ?? 1,
              block.range?.end_line ?? block.range?.start_line ?? 1,
            )}
          </div>
        ),
      )}
    </div>
  );
}

function MessageItem({
  workspaceId,
  sessionId,
  itemId,
  modelRef,
}: {
  workspaceId: string;
  sessionId: string;
  itemId: string;
  modelRef?: import("../../generated/protocol").ModelRef;
}) {
  const item = useSessionStore((state) => state.sessions[sessionId]?.items[itemId]);
  if (!item) return null;
  return <ItemBody workspaceId={workspaceId} item={item} modelRef={modelRef} />;
}

function ItemBody({
  workspaceId,
  item,
  modelRef,
}: {
  workspaceId: string;
  item: ChatItemState;
  modelRef?: import("../../generated/protocol").ModelRef;
}) {
  if (item.kind === "user") {
    return (
      <div className="message message-user">
        <span className="message-author">{vi.chat.you}</span>
        {item.content ? <UserContent content={item.content} /> : null}
      </div>
    );
  }
  if (item.kind === "reasoning") {
    return (
      <details className="message message-reasoning">
        <summary>{vi.chat.reasoning}</summary>
        <Markdown text={item.text} />
      </details>
    );
  }
  if (item.kind === "tool") {
    return item.tool ? <ToolCallCard tool={item.tool} /> : null;
  }
  if (item.kind === "subagent") {
    return item.subagent ? (
      <SubagentCard
        subagent={item.subagent}
        workspaceId={workspaceId}
        modelRef={modelRef}
      />
    ) : null;
  }
  return (
    <div className="message message-assistant">
      <span className="message-author">{vi.chat.assistant}</span>
      <Markdown text={item.text} />
      {!item.complete ? <span className="streaming-dot" aria-hidden="true" /> : null}
    </div>
  );
}

function TurnError({ sessionId, turn }: { sessionId: string; turn: TurnRecord }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function retry() {
    setBusy(true);
    setError(null);
    try {
      await retryTurn(sessionId, turn.turnId);
    } catch {
      setError(vi.chat.sendFailed);
    } finally {
      setBusy(false);
    }
  }

  const failed = turn.state === "failed" || turn.state === "failed_cleanup" || turn.state === "interrupted";
  return (
    <div className="error-card" role="alert">
      <strong>{failed ? vi.chat.turnFailed : vi.chat.turnCancelled}</strong>
      {turn.error ? <p>{turn.error}</p> : null}
      <p className="muted">
        {vi.chat.stopReason}: {vi.chat.stopReasonLabel(turn.stopReason ?? "")}
      </p>
      {error ? <p className="error-text">{error}</p> : null}
      {failed ? (
        <button type="button" className="ghost small" onClick={() => void retry()} disabled={busy}>
          {vi.chat.retry}
        </button>
      ) : null}
    </div>
  );
}

function PendingPermissionCard({
  sessionId,
  requestId,
}: {
  sessionId: string;
  requestId: string;
}) {
  const pending = useSessionStore(
    (state) => state.sessions[sessionId]?.permissions[requestId],
  );
  if (!pending) return null;
  return <PermissionCard request={pending.request} />;
}

function TurnView({
  workspaceId,
  sessionId,
  turnId,
}: {
  workspaceId: string;
  sessionId: string;
  turnId: string;
}) {
  const turn = useSessionStore((state) =>
    state.sessions[sessionId]?.turns.find((candidate) => candidate.turnId === turnId),
  );
  const pending = useSessionStore(
    (state) => state.sessions[sessionId]?.permissions,
  );
  const allChangesets = useSessionStore(
    (state) => state.sessions[sessionId]?.changesets,
  );
  const changesets = changesetsForTurn(allChangesets, turnId);
  if (!turn) return null;
  const showError =
    turn.state === "failed" ||
    turn.state === "failed_cleanup" ||
    turn.state === "interrupted" ||
    turn.state === "cancelled";
  const permissions = Object.entries(pending ?? {}).filter(
    (entry): entry is [string, PendingPermission] => entry[1]?.turnId === turnId,
  );
  const rendered = new Set<string>();
  return (
    <article className="turn">
      <div className="turn-models">
        {turn.calls.length > 0
          ? turn.calls.map((call) => (
              <span className="model-badge" key={call.callId} title={call.protocol}>
                {vi.chat.callBadge(call.providerId, call.modelId)}
                {call.finished ? "" : "…"}
              </span>
            ))
          : turn.modelRef
            ? (
                <span className="model-badge">
                  {vi.chat.callBadge(turn.modelRef.provider_id, turn.modelRef.model_id)}
                </span>
              )
            : null}
      </div>
      {turn.itemIds.map((itemId) => {
        const item = useSessionStore.getState().sessions[sessionId]?.items[itemId];
        const toolCallId = item?.tool?.toolCallId;
        const matching = permissions.filter(
          ([, entry]) => toolCallId !== undefined && entry.request.tool_call_id === toolCallId,
        );
        for (const [requestId] of matching) rendered.add(requestId);
        return (
          <div key={itemId} className="turn-item">
            <MessageItem
              workspaceId={workspaceId}
              sessionId={sessionId}
              itemId={itemId}
              modelRef={turn.modelRef}
            />
            {matching.map(([requestId]) => (
              <PendingPermissionCard
                key={requestId}
                sessionId={sessionId}
                requestId={requestId}
              />
            ))}
          </div>
        );
      })}
      {permissions
        .filter(([requestId]) => !rendered.has(requestId))
        .map(([requestId]) => (
          <PendingPermissionCard key={requestId} sessionId={sessionId} requestId={requestId} />
        ))}
      {changesets.length > 0 ? (
        <div className="turn-changesets">
          <span className="turn-changesets-label">{vi.chat.changesets}</span>
          {changesets.map((changeset) => (
            <button
              key={changeset.changesetId}
              type="button"
              className="ghost small"
              onClick={() =>
                useUiStore.getState().openReview({
                  sessionId,
                  turnId,
                  changesetId: changeset.changesetId,
                })
              }
            >
              {vi.chat.reviewChangeset} · {changeset.files.length}
            </button>
          ))}
        </div>
      ) : null}
      {showError ? <TurnError sessionId={sessionId} turn={turn} /> : null}
    </article>
  );
}

/** Distance from the bottom (px) that still counts as "following" the chat. */
const FOLLOW_THRESHOLD = 48;

/**
 * Keeps the chat pinned to the newest content while the user is at the
 * bottom; once they scroll up to read, streaming no longer moves the view.
 * A ResizeObserver on the content fires once per frame after layout, so
 * following costs no extra layout pass per streamed chunk (NFR-M1-001).
 */
function useFollowBottom(sessionId: string | undefined) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const following = useRef(true);

  useEffect(() => {
    const scroller = scrollRef.current;
    const content = contentRef.current;
    if (!scroller || !content) return;
    following.current = true;
    scroller.scrollTop = scroller.scrollHeight;
    const onScroll = () => {
      following.current =
        scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= FOLLOW_THRESHOLD;
    };
    const observer = new ResizeObserver(() => {
      if (following.current) scroller.scrollTop = scroller.scrollHeight;
    });
    scroller.addEventListener("scroll", onScroll, { passive: true });
    observer.observe(content);
    return () => {
      scroller.removeEventListener("scroll", onScroll);
      observer.disconnect();
    };
  }, [sessionId]);

  return { scrollRef, contentRef };
}

export function ChatPanel({ workspaceId }: { workspaceId: string }) {
  const sessionId = useWorkspaceStore(
    (state) => state.activeSessionByWorkspace[workspaceId],
  );
  const turnIds = useSessionStore((state) =>
    sessionId ? (state.sessions[sessionId]?.turns.map((turn) => turn.turnId).join("\n") ?? "") : "",
  );
  const compacting = useSessionStore(
    (state) => (sessionId ? state.sessions[sessionId]?.compacting != null : false),
  );
  const loadError = useSessionStore((state) =>
    sessionId ? state.sessions[sessionId]?.loadError : undefined,
  );
  const todo = useSessionStore((state) =>
    sessionId ? state.sessions[sessionId]?.todo : undefined,
  );
  const hasMoreBefore = useSessionStore((state) =>
    sessionId ? state.sessions[sessionId]?.hasMoreBefore : false,
  );
  const loadingMore = useSessionStore((state) =>
    sessionId ? state.sessions[sessionId]?.loadingMore : false,
  );
  const streaming = useSessionStore((state) =>
    sessionId ? state.sessions[sessionId]?.currentTurnId !== undefined : false,
  );

  useEffect(() => {
    if (sessionId) void selectSession(workspaceId, sessionId);
  }, [sessionId, workspaceId]);
  const { scrollRef, contentRef } = useFollowBottom(sessionId);

  return (
    <section className="chat-panel" aria-label={vi.chat.ariaLabel}>
      {!sessionId ? (
        <p className="empty-state">{vi.chat.noSession}</p>
      ) : (
        <>
          <div className="chat-scroll" ref={scrollRef}>
            <div className="chat-content" ref={contentRef}>
            {loadError ? <p className="error-text">{vi.session.loadFailed}</p> : null}
            {hasMoreBefore ? (
              <button
                type="button"
                className="ghost small load-more"
                onClick={() => void loadMoreHistory(sessionId)}
                disabled={loadingMore}
              >
                {loadingMore ? vi.chat.loadingMore : vi.chat.loadMore}
              </button>
            ) : null}
            {turnIds.length === 0 ? (
              <p className="empty-state">{vi.chat.empty}</p>
            ) : (
              turnIds.split("\n").map((turnId) => (
                <TurnView
                  key={turnId}
                  workspaceId={workspaceId}
                  sessionId={sessionId}
                  turnId={turnId}
                />
              ))
            )}
            {compacting ? <div className="compaction-indicator">{vi.chat.compaction}</div> : null}
            </div>
          </div>
          {todo && todo.length > 0 && streaming ? <TodoList items={todo} /> : null}
          <Composer sessionId={sessionId} workspaceId={workspaceId} />
        </>
      )}
    </section>
  );
}
