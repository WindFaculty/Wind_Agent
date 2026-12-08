import { useState } from "react";
import type { ToolKind, ToolStatus } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import type { ToolCallState } from "../../state/sessionStore";

const KIND_ICONS: Record<ToolCallState["kind"], string> = {
  read: "📄",
  edit: "✏️",
  exec: "▶",
  net: "🌐",
  agent: "🤖",
  search: "🔎",
  browser: "🧭",
  other: "•",
};

const KIND_LABELS: Record<ToolKind, string> = vi.chat.toolKinds;
const STATUS_LABELS: Record<ToolStatus, string> = vi.chat.toolStatus;

export function ToolCallCard({ tool }: { tool: ToolCallState }) {
  const [fullOutput, setFullOutput] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  async function loadFull() {
    if (!tool.contentRef) return;
    setLoading(true);
    setError(null);
    try {
      const result = await activeHost().call("blob/read", {
        ref: tool.contentRef,
        offset: 0,
        len: 512 * 1024,
      });
      setFullOutput(result.content);
    } catch {
      setError(vi.chat.loadFullFailed);
    } finally {
      setLoading(false);
    }
  }

  return (
    <article className="tool-card">
      <header className="tool-card-header">
        <span className="tool-icon" aria-hidden="true">
          {KIND_ICONS[tool.kind]}
        </span>
        <span className="tool-kind">{KIND_LABELS[tool.kind]}</span>
        <strong className="tool-title">{tool.title}</strong>
        <span className={`tool-status tool-status-${tool.status}`}>
          {STATUS_LABELS[tool.status]}
        </span>
      </header>
      {tool.argsPreview ? <pre className="tool-args">{tool.argsPreview}</pre> : null}
      {tool.outputPreview ? (
        <div className="tool-output-wrap">
          <span className="tool-label">{vi.chat.output}</span>
          <pre className="tool-output">{tool.outputPreview}</pre>
        </div>
      ) : null}
      {tool.contentRef ? (
        <button type="button" className="ghost small" onClick={() => void loadFull()} disabled={loading}>
          {vi.chat.viewFull}
        </button>
      ) : null}
      {fullOutput !== null ? <pre className="tool-output">{fullOutput}</pre> : null}
      {error ? <span className="error-text">{error}</span> : null}
    </article>
  );
}
