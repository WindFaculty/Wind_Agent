import { useEffect, useMemo, useRef } from "react";
import { compact } from "../../../lib/format";
import { cx } from "../../../shared/lib/cx";
import { EmptyState } from "../../../shared/ui";
import type { AgentMessage } from "../../../shared/types/agent";
import { relativeAgeMs } from "../format";
import type { StreamingMessage } from "../state";
import { AttachmentChip, MessagePartView } from "./MessageParts";

const ROLE_LABEL: Record<AgentMessage["role"], string> = {
  user: "You",
  assistant: "Agent",
  system: "System",
  tool: "Tool",
};

interface ChatRow {
  message: AgentMessage;
  streaming: boolean;
}

function syntheticMessage(item: StreamingMessage, sessionId: string): AgentMessage {
  return {
    id: item.id,
    sessionId,
    role: item.role,
    at: item.at,
    phase: "streaming",
    parts: [{ kind: "text", text: item.text }],
    model: null,
    tokens: null,
    attachments: [],
  };
}

/** Fetched page merged with the live delta overlay, in arrival order. */
export function MessageList({
  sessionId,
  messages,
  streaming,
}: {
  sessionId: string;
  messages: AgentMessage[];
  streaming: Record<string, StreamingMessage>;
}) {
  const containerRef = useRef<HTMLDivElement>(null);

  const rows = useMemo<ChatRow[]>(() => {
    const fetchedIds = new Set(messages.map((message) => message.id));
    const live = Object.values(streaming);
    const merged: ChatRow[] = messages.map((message) => {
      const overlay = streaming[message.id];
      if (!overlay) return { message, streaming: message.phase === "streaming" };
      // While deltas are arriving they are the authoritative text; the final
      // refetch brings the completed message with its full parts.
      return { message: { ...message, parts: [{ kind: "text", text: overlay.text }] }, streaming: true };
    });
    for (const item of live) {
      if (!fetchedIds.has(item.id)) merged.push({ message: syntheticMessage(item, sessionId), streaming: true });
    }
    return merged.sort((a, b) => a.message.at - b.message.at);
  }, [messages, streaming, sessionId]);

  useEffect(() => {
    const node = containerRef.current;
    if (node) node.scrollTop = node.scrollHeight;
  }, [rows.length]);

  return (
    <div ref={containerRef} className="min-h-0 flex-1 overflow-y-auto">
      {rows.length === 0 ? (
        <div className="p-4">
          <EmptyState icon="message" title="No messages yet" description="Send the first message to start this session's turn." />
        </div>
      ) : (
        <div className="mx-auto flex w-full max-w-3xl flex-col gap-3 p-3">
          {rows.map((row) => (
            <MessageBubble key={row.message.id} message={row.message} streaming={row.streaming} />
          ))}
        </div>
      )}
    </div>
  );
}

function MessageBubble({ message, streaming }: ChatRow) {
  const isUser = message.role === "user";
  const isSystem = message.role === "system" || message.role === "tool";
  return (
    <div className={cx("flex", isUser ? "justify-end" : "justify-start")}>
      <article
        className={cx(
          "flex w-fit max-w-[88%] flex-col gap-1.5 rounded-lg border px-3 py-2",
          isUser ? "border-accent/40 bg-accent-soft" : "border-line bg-surface-1",
          isSystem && "w-full",
        )}
      >
        <header className="flex items-center gap-2 font-mono text-[9.5px] uppercase tracking-widest text-subtle">
          <span className={cx(isUser ? "text-accent" : "text-muted")}>{ROLE_LABEL[message.role]}</span>
          {message.model ? <span className="min-w-0 truncate normal-case tracking-normal text-muted">{message.model}</span> : null}
          <span className="ml-auto shrink-0 normal-case tracking-normal">{relativeAgeMs(message.at)}</span>
          {streaming ? <span className="shrink-0 animate-pulse text-accent">streaming…</span> : null}
        </header>
        {message.parts.map((part, index) => (
          <MessagePartView key={`${message.id}-${index}`} part={part} />
        ))}
        {message.attachments.length > 0 ? (
          <div className="flex flex-wrap gap-1">
            {message.attachments.map((attachment) => (
              <AttachmentChip key={attachment.id} attachment={attachment} />
            ))}
          </div>
        ) : null}
        {message.tokens?.total != null ? (
          <div className="text-right font-mono text-[9.5px] text-subtle">{compact(message.tokens.total)} tok</div>
        ) : null}
      </article>
    </div>
  );
}
