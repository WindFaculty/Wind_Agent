import { useEffect, useState } from "react";
import type { ContentBlock } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { retryTurn, selectSession } from "../../state/runtime";
import {
  useSessionStore,
  type ChatItemState,
  type TurnRecord,
} from "../../state/sessionStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { Composer } from "./Composer";
import { Markdown } from "./Markdown";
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

function MessageItem({ sessionId, itemId }: { sessionId: string; itemId: string }) {
  const item = useSessionStore((state) => state.sessions[sessionId]?.items[itemId]);
  if (!item) return null;
  return <ItemBody item={item} />;
}

function ItemBody({ item }: { item: ChatItemState }) {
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
        {vi.chat.stopReason}: {turn.stopReason}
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

function TurnView({ sessionId, turnId }: { sessionId: string; turnId: string }) {
  const turn = useSessionStore((state) =>
    state.sessions[sessionId]?.turns.find((candidate) => candidate.turnId === turnId),
  );
  if (!turn) return null;
  const showError =
    turn.state === "failed" ||
    turn.state === "failed_cleanup" ||
    turn.state === "interrupted" ||
    turn.state === "cancelled";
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
      {turn.itemIds.map((itemId) => (
        <MessageItem key={itemId} sessionId={sessionId} itemId={itemId} />
      ))}
      {showError ? <TurnError sessionId={sessionId} turn={turn} /> : null}
    </article>
  );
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

  useEffect(() => {
    if (sessionId) void selectSession(workspaceId, sessionId);
  }, [sessionId, workspaceId]);

  return (
    <section className="chat-panel" aria-label={vi.chat.ariaLabel}>
      {!sessionId ? (
        <p className="empty-state">{vi.chat.noSession}</p>
      ) : (
        <>
          <div className="chat-scroll">
            {loadError ? <p className="error-text">{vi.session.loadFailed}</p> : null}
            {turnIds.length === 0 ? (
              <p className="empty-state">{vi.chat.empty}</p>
            ) : (
              turnIds.split("\n").map((turnId) => (
                <TurnView key={turnId} sessionId={sessionId} turnId={turnId} />
              ))
            )}
            {compacting ? <div className="compaction-indicator">{vi.chat.compaction}</div> : null}
          </div>
          <Composer sessionId={sessionId} workspaceId={workspaceId} />
        </>
      )}
    </section>
  );
}
