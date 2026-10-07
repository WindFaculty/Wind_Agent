import { cx } from "../../../shared/lib/cx";
import { Badge, Icon, StatusDot } from "../../../shared/ui";
import type { ChatAttachment, MessagePart } from "../../../shared/types/agent";
import { formatBytes, formatDuration, runtimeTone } from "../format";

const ATTACHMENT_ICON: Record<ChatAttachment["kind"], "file" | "image" | "package"> = {
  file: "file",
  image: "image",
  other: "package",
};

export function AttachmentChip({ attachment }: { attachment: ChatAttachment }) {
  return (
    <span className="inline-flex max-w-56 items-center gap-1.5 rounded border border-line bg-surface-2 px-1.5 py-0.5 text-[10.5px] text-muted">
      <Icon name={ATTACHMENT_ICON[attachment.kind]} size={11} className="shrink-0" />
      <span className="min-w-0 truncate">{attachment.name}</span>
      <span className="shrink-0 font-mono text-[9.5px] text-subtle">{formatBytes(attachment.sizeBytes)}</span>
    </span>
  );
}

/** One `MessagePart`, rendered distinctly per kind (section 10: chat support). */
export function MessagePartView({ part }: { part: MessagePart }) {
  switch (part.kind) {
    case "text":
      return <p className="whitespace-pre-wrap text-[13px] leading-relaxed text-text">{part.text}</p>;

    case "thinking":
      return (
        <div className="rounded-md border border-dashed border-line-strong/60 px-2.5 py-1.5">
          <div className="mb-0.5 flex items-center gap-1.5 font-mono text-[9.5px] font-semibold uppercase tracking-widest text-subtle">
            <Icon name="lightbulb" size={11} />
            thinking
          </div>
          <p className="whitespace-pre-wrap text-[12px] italic leading-relaxed text-muted">{part.text}</p>
        </div>
      );

    case "tool_call":
      return (
        <div className="flex items-center gap-2 rounded-md border border-line bg-surface-2 px-2.5 py-1.5">
          <Icon name="terminal" size={13} className="shrink-0 text-accent" />
          <span className="shrink-0 font-mono text-[11px] text-text">{part.tool}</span>
          <span className="min-w-0 flex-1 truncate text-[11.5px] text-muted">{part.summary}</span>
          {part.risk === "high" ? (
            <Badge tone="bad">high risk</Badge>
          ) : part.risk === "medium" ? (
            <Badge tone="warn">medium risk</Badge>
          ) : null}
        </div>
      );

    case "tool_result":
      return (
        <div className="flex items-center gap-2 rounded-md border border-line bg-surface-2 px-2.5 py-1.5">
          <Icon
            name={part.ok ? "check-circle" : "alert"}
            size={13}
            className={cx("shrink-0", part.ok ? "text-ok" : "text-bad")}
          />
          <span className="shrink-0 font-mono text-[11px] text-text">{part.tool}</span>
          <span className="min-w-0 flex-1 truncate text-[11.5px] text-muted">{part.summary}</span>
          {part.durationMs != null ? (
            <span className="shrink-0 font-mono text-[10px] text-subtle">{formatDuration(part.durationMs)}</span>
          ) : null}
          <Badge tone={part.ok ? "ok" : "bad"}>{part.ok ? "ok" : "failed"}</Badge>
        </div>
      );

    case "approval": {
      const tone = part.state === "approved" ? "ok" : part.state === "denied" ? "bad" : "warn";
      return (
        <div className="flex flex-col gap-1 rounded-md border border-warn/40 bg-warn-soft px-2.5 py-2">
          <div className="flex items-center gap-1.5">
            <Icon name="shield" size={13} className="shrink-0 text-warn" />
            <span className="min-w-0 flex-1 truncate text-[12px] font-medium text-heading">Approval · {part.tool}</span>
            <Badge tone={tone}>{part.state}</Badge>
          </div>
          <p className="text-[11.5px] leading-relaxed text-muted">{part.reason}</p>
        </div>
      );
    }

    case "subagent":
      return (
        <div className="flex items-center gap-2 rounded-md border border-accent/40 bg-accent-soft px-2.5 py-1.5">
          <Icon name="users" size={13} className="shrink-0 text-accent" />
          <span className="shrink-0 text-[12px] font-medium text-heading">{part.name}</span>
          <span className="min-w-0 flex-1 truncate text-[11px] text-muted">{part.role}</span>
          <StatusDot tone={runtimeTone(part.state)} pulse={part.state === "RUNNING"} />
          <Badge tone={runtimeTone(part.state)}>{part.state}</Badge>
        </div>
      );

    case "error":
      return (
        <div className="flex flex-col gap-0.5 rounded-md border border-bad/40 bg-bad-soft px-2.5 py-2">
          <div className="flex items-center gap-1.5 text-[12px] font-semibold text-bad">
            <Icon name="alert" size={13} className="shrink-0" />
            {part.code ?? "error"}
          </div>
          <p className="text-[11.5px] leading-relaxed text-text">{part.message}</p>
        </div>
      );

    default:
      return null;
  }
}
