import type { ModelRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { selectSession } from "../../state/runtime";
import { useSessionStore, type SubagentState } from "../../state/sessionStore";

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
  const childModel = useSessionStore(
    (state) => state.sessions[subagent.childSessionId]?.modelRef,
  );
  const finalText = useSessionStore((state) => {
    if (subagent.summaryItemId === undefined) return undefined;
    return state.sessions[subagent.childSessionId]?.items[subagent.summaryItemId]?.text;
  });
  const elapsed = subagentDurationLabel(subagent);
  const model = childModel ?? modelRef;
  const status = statusLabel(subagent.status);
  return (
    <article className={`subagent-card subagent-${subagent.status}`}>
      <header className="subagent-card-header">
        <span className="subagent-icon" aria-hidden="true">
          🤖
        </span>
        <span className="subagent-agent">{agentLabel(subagent.agent)}</span>
        {subagent.version ? (
          <span className="subagent-version">
            {vi.chat.subagent.version(subagent.version)}
          </span>
        ) : null}
        <span className={`subagent-status subagent-status-${subagent.status}`}>
          {status}
        </span>
      </header>
      <p className="subagent-task">{subagent.task}</p>
      <p className="subagent-meta">
        {model
          ? `${vi.chat.subagent.model}: ${vi.chat.callBadge(model.provider_id, model.model_id)}`
          : null}
        {model && elapsed ? " · " : null}
        {elapsed}
      </p>
      {finalText ? (
        <div className="subagent-final">
          <span className="tool-label">{vi.chat.subagent.finalMessage}</span>
          <pre className="subagent-final-text">{finalText}</pre>
        </div>
      ) : null}
      <button
        type="button"
        className="ghost small"
        onClick={() => void selectSession(workspaceId, subagent.childSessionId)}
      >
        {vi.chat.subagent.open}
      </button>
    </article>
  );
}
