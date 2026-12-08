import {
  Bot,
  Check,
  ChevronDown,
  ChevronRight,
  Circle,
  Copy,
  FileText,
  Globe,
  Loader2,
  Pause,
  Pencil,
  Search,
  Terminal,
  X,
} from "lucide-react";
import { useState } from "react";
import type { ToolKind } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useSessionStore, type ToolCallState } from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import {
  durationText,
  outputTail,
  parseExitCode,
  patchStats,
  toolRowSummary,
  webSearchModel,
} from "./turnFormat";

const KIND_ICONS: Record<ToolKind, typeof FileText> = {
  read: FileText,
  edit: Pencil,
  exec: Terminal,
  net: Globe,
  agent: Bot,
  search: Search,
  browser: Globe,
  other: Circle,
};

function StatusIcon({ tool, asking }: { tool: ToolCallState; asking: boolean }) {
  if (asking) return <Pause size={14} aria-hidden="true" />;
  if (tool.status === "pending" || tool.status === "running") {
    return <Loader2 size={14} className="tool-spin" aria-hidden="true" />;
  }
  if (tool.status === "completed") return <Check size={14} aria-hidden="true" />;
  return <X size={14} aria-hidden="true" />;
}

export function ToolCallRow({
  tool,
  workspaceId,
  sessionId,
}: {
  tool: ToolCallState;
  workspaceId: string;
  sessionId: string;
}) {
  const asking = useSessionStore((state) =>
    Object.values(state.sessions[sessionId]?.permissions ?? {}).some(
      (pending) => pending.request.tool_call_id === tool.toolCallId,
    ),
  );
  const [expanded, setExpanded] = useState(tool.tool === "web_search");
  const [opening, setOpening] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copiedUrl, setCopiedUrl] = useState<string | null>(null);
  const summary = toolRowSummary(tool);
  const search = webSearchModel(tool);
  const stats = patchStats(tool);
  const duration = durationText(
    tool.startedAt === undefined || tool.finishedAt === undefined
      ? null
      : tool.finishedAt - tool.startedAt,
  );
  const exitCode = parseExitCode(tool.outputPreview);
  const tail = tool.outputPreview ? outputTail(tool.outputPreview) : null;
  const Icon = KIND_ICONS[tool.kind];
  const canOpenFull = tool.contentRef !== undefined || tool.outputPreview !== undefined;

  async function openFull() {
    if (opening) return;
    setOpening(true);
    setError(null);
    try {
      let content = tool.outputPreview ?? "";
      if (tool.contentRef) {
        const result = await activeHost().call("blob/read", {
          ref: tool.contentRef,
          offset: 0,
          len: 512 * 1024,
        });
        content = result.content;
      }
      useUiStore.getState().openOutputTab(workspaceId, summary.verb, content);
    } catch {
      setError(vi.chat.loadFullFailed);
    } finally {
      setOpening(false);
    }
  }

  async function copyCitationUrl(url: string) {
    try {
      await navigator.clipboard.writeText(url);
      setCopiedUrl(url);
    } catch {
      setCopiedUrl(null);
    }
  }

  return (
    <div
      className={`tool-row tool-row-${tool.status}${asking ? " is-asking" : ""}`}
      data-testid="tool-row"
      data-tool={tool.tool}
      data-status={tool.status}
    >
      <button
        type="button"
        className="tool-row-line"
        data-testid="tool-row-toggle"
        aria-expanded={expanded}
        onClick={() => setExpanded((value) => !value)}
      >
        <span className={`tool-status-icon tool-status-${asking ? "pending" : tool.status}`}>
          <StatusIcon tool={tool} asking={asking} />
        </span>
        <Icon size={13} aria-hidden="true" className="tool-kind-icon" />
        <span className="tool-verb">{summary.verb}</span>
        <span className="tool-target" title={summary.target}>
          {summary.target}
        </span>
        {search?.backendLabel ? (
          <span className="tool-search-backend" data-testid="tool-search-backend">
            {search.backendLabel}
          </span>
        ) : null}
        {stats ? (
          <span className="tool-row-stats">
            <span className="tool-added">+{stats.added}</span>
            <span className="tool-removed">−{stats.removed}</span>
          </span>
        ) : null}
        {exitCode !== null ? (
          <span className={`tool-exit${exitCode === 0 ? "" : " is-error"}`}>
            {vi.chat.exitCode(exitCode)}
          </span>
        ) : null}
        {duration ? <span className="tool-duration">{duration}</span> : null}
        {expanded ? (
          <ChevronDown size={13} aria-hidden="true" className="tool-caret" />
        ) : (
          <ChevronRight size={13} aria-hidden="true" className="tool-caret" />
        )}
      </button>
      {expanded ? (
        <div className="tool-row-body">
          {search ? (
            <div className="web-search-details" data-testid="web-search-details">
              <div className="web-search-meta">
                {search.query ? (
                  <span className="web-search-query" data-testid="web-search-query">
                    {vi.chat.webSearch.query}: <code>{search.query}</code>
                  </span>
                ) : null}
                {search.backendLabel ? (
                  <span className="web-search-backend" data-testid="web-search-backend">
                    {vi.chat.webSearch.backend}: {search.backendLabel}
                  </span>
                ) : null}
                <span className="web-search-untrusted" data-testid="web-search-untrusted-label">
                  {search.untrustedLabel}
                </span>
              </div>
              {search.citations.length > 0 ? (
                <ul className="web-citations" data-testid="web-citations">
                  {search.citations.map((citation) => (
                    <li
                      key={`${citation.n}-${citation.url}`}
                      className="web-citation"
                      data-testid="web-citation"
                    >
                      <span className="web-citation-index">[{citation.n}]</span>
                      {citation.safeHref ? (
                        <a
                          href={citation.safeHref}
                          className="web-citation-link"
                          data-testid="web-citation-link"
                          title={vi.chat.webSearch.copyUrl}
                          onClick={(event) => {
                            event.preventDefault();
                            void copyCitationUrl(citation.url);
                          }}
                        >
                          {citation.title}
                        </a>
                      ) : (
                        <button
                          type="button"
                          className="ghost small web-citation-link"
                          data-testid="web-citation-link"
                          title={vi.chat.webSearch.copyUrl}
                          onClick={() => void copyCitationUrl(citation.url)}
                        >
                          {citation.title}
                        </button>
                      )}
                      <span className="web-citation-domain">{citation.domain}</span>
                      {citation.date ? (
                        <span className="web-citation-date">{citation.date}</span>
                      ) : null}
                      <button
                        type="button"
                        className="ghost icon-button web-citation-copy"
                        data-testid="web-citation-copy"
                        aria-label={vi.chat.webSearch.copyUrl}
                        title={
                          copiedUrl === citation.url
                            ? vi.chat.webSearch.copiedUrl
                            : vi.chat.webSearch.copyUrl
                        }
                        onClick={() => void copyCitationUrl(citation.url)}
                      >
                        {copiedUrl === citation.url ? (
                          <Check size={12} aria-hidden="true" />
                        ) : (
                          <Copy size={12} aria-hidden="true" />
                        )}
                      </button>
                      {copiedUrl === citation.url ? (
                        <span className="web-citation-copied" data-testid="web-citation-copied">
                          {vi.chat.webSearch.copiedUrl}
                        </span>
                      ) : null}
                    </li>
                  ))}
                </ul>
              ) : null}
            </div>
          ) : null}
          {tail ? (
            <>
              {tail.hiddenLines > 0 ? (
                <span className="tool-hidden-lines">
                  {vi.chat.hiddenLines(tail.hiddenLines)}
                </span>
              ) : null}
              <pre className="tool-row-output">{tail.text}</pre>
            </>
          ) : null}
          {canOpenFull ? (
            <button
              type="button"
              className="ghost small"
              data-testid="tool-open-full"
              onClick={() => void openFull()}
              disabled={opening}
            >
              {vi.chat.openFull}
            </button>
          ) : null}
          {error ? <span className="error-text">{error}</span> : null}
        </div>
      ) : null}
    </div>
  );
}
