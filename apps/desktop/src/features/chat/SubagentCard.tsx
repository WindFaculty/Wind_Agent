import { Bot, ExternalLink, Loader2 } from "lucide-react";
import type { ModelRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { selectSession } from "../../state/runtime";
import { useSessionStore, type SubagentState } from "../../state/sessionStore";
import { shortModelName } from "./turnFormat";

function agentLabel(agent: string): string {
  if (agent === "internal") return vi.chat.subagent.agentInternal;
  if (agent === "codex") return vi.chat.subagent.agentCodex;
  if (agent === "claude_code") return vi.chat.subagent.agentClaude;
  if (agent.startsWith("acp:")) return vi.chat.subagent.agentAcp(agent.slice(4));
  return agent;
}

function statusLabel(status: string): string {
  switch (status) {
    case "completed":
      return vi.chat.subagent.statusCompleted;
    case "cancelled":
      return vi.chat.subagent.statusCancelled;
    case "failed":
      return vi.chat.subagent.statusFailed;
    default:
      return vi.chat.subagent.statusRunning;
  }
}

export function subagentDurationLabel(subagent: SubagentState): string | null {
  if (subagent.finishedAt === undefined) return null;
  const seconds = Math.max(0, Math.round((subagent.finishedAt - subagent.startedAt) / 1000));
  return vi.chat.subagent.duration(seconds);
}

export function SubagentCard({
  subagent,
  workspaceId,
  modelRef,
}: {
  subagent: SubagentState;
  workspaceId: string;
  modelRef?: ModelRef;
}) {
  const childModel = useSessionStore((state) => state.sessions[subagent.childSessionId]?.modelRef);
  const finalText = useSessionStore((state) => {
    if (subagent.summaryItemId === undefined) return undefined;
    return state.sessions[subagent.childSessionId]?.items[subagent.summaryItemId]?.text;
  });
  const elapsed = subagentDurationLabel(subagent);
  const model = childModel ?? modelRef;
  const status = statusLabel(subagent.status);
  const running = subagent.status === "running";
  return (
    <article className={`subagent-card subagent-${subagent.status}`} data-testid="subagent-card">
      <div className="subagent-row">
        {running ? (
          <Loader2 size={13} className="tool-spin" aria-hidden="true" />
        ) : (
          <Bot size={13} aria-hidden="true" />
        )}
        <strong className="subagent-agent">{agentLabel(subagent.agent)}</strong>
        {subagent.version ? (
          <span className="subagent-version">{vi.chat.subagent.version(subagent.version)}</span>
        ) : null}
        <span className={`subagent-status subagent-status-${subagent.status}`}>{status}</span>
        {model ? (
          <span className="subagent-model" title={vi.chat.callBadge(model.provider_id, model.model_id)}>
            {shortModelName(model.model_id)}
          </span>
        ) : null}
        {elapsed ? <span className="muted">{elapsed}</span> : null}
        <button
          type="button"
          className="ghost icon-button"
          data-testid="subagent-open"
          aria-label={vi.chat.subagent.open}
          title={vi.chat.subagent.open}
          onClick={() => void selectSession(workspaceId, subagent.childSessionId)}
        >
          <ExternalLink size={13} aria-hidden="true" />
        </button>
      </div>
      {subagent.task ? (
        <p className="subagent-task" title={subagent.task}>
          {subagent.task}
        </p>
      ) : null}
      {finalText ? (
        <details className="subagent-final">
          <summary>{vi.chat.subagent.finalMessage}</summary>
          <pre className="subagent-final-text">{finalText}</pre>
        </details>
      ) : null}
    </article>
  );
}
