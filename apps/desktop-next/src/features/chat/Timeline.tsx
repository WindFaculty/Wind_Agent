import { ChevronRight, FileText, ListTree } from "lucide-react";
import { memo } from "react";
import { useDocs } from "@/entities/document";
import { quoteText } from "@/entities/excerpt";
import { useImage, useInlineImage, type ContentBlock } from "@/shared/api";
import { cx } from "@/shared/lib/cx";
import { baseName, formatTime } from "@/shared/lib/format";
import { Markdown } from "@/shared/ui/markdown/Markdown";
import css from "./Timeline.module.css";
import type { Entry, Step } from "./entries";

type ImageBlock = Extract<ContentBlock, { type: "image" }>;

function Picture({ block }: { block: ImageBlock }) {
  const { source } = block;
  const stored = useImage(source.kind === "blob" ? source.blob_id : undefined);
  const inline = useInlineImage(source.kind === "inline" ? source.base64 : undefined, block.media_type);
  const url = stored ?? inline;
  const alt = block.alt ?? "Ảnh đính kèm";
  return url ? <img className={css.picture} src={url} alt={alt} /> : <span className={css.file}>{alt}</span>;
}

function Content({ block }: { block: ContentBlock }) {
  if (block.type === "text") return <p className={css.typed}>{block.text}</p>;
  if (block.type === "image") return <Picture block={block} />;
  if (block.type === "file")
    return (
      <span className={css.file} title={block.path}>
        <FileText size={14} />
        {baseName(block.path)}
        {block.range && `, dòng ${block.range.start_line}–${block.range.end_line}`}
      </span>
    );
  if (block.type === "quote")
    return (
      <blockquote className={css.quote} title={block.path}>
        {quoteText(block.quote)}
        <span>
          {baseName(block.path)}
          {block.range && `, dòng ${block.range.start_line}–${block.range.end_line}`}
        </span>
      </blockquote>
    );
  return null;
}

const STATE_WORDS = { running: "đang làm", waiting: "chờ bạn", done: "", failed: "không xong" } as const;

function StepRow({ step }: { step: Step }) {
  const open = useDocs((docs) => docs.open);
  const { output } = step;
  return (
    <li className={cx(css.step, css[step.state])}>
      <b>{step.verb}</b>
      {output === undefined ? (
        <span>{step.text}</span>
      ) : (
        <button type="button" onClick={() => open("agent", { id: output, title: step.text, kind: "blob", blobId: output })}>
          {step.text}
        </button>
      )}
      <em>{STATE_WORDS[step.state]}</em>
    </li>
  );
}

const By = ({ name, at }: { name: string; at: number | undefined }) => (
  <div className={css.by}>{at === undefined ? name : `${name}, ${formatTime(at)}`}</div>
);

/** A message the agent has yet to read. */
export const QueuedView = ({ content, note }: { content: ContentBlock[]; note: string }) => (
  <article className={cx(css.user, css.queued)}>
    <div className={css.by}>{note}</div>
    {content.map((block, index) => (
      <Content key={index} block={block} />
    ))}
  </article>
);

export const EntryView = memo(function EntryView({ entry }: { entry: Entry }) {
  const open = useDocs((docs) => docs.open);
  switch (entry.type) {
    case "user":
      return (
        <article className={css.user}>
          <By name={entry.system ? "Hệ thống" : "Bạn"} at={entry.at} />
          {entry.content.map((block, index) => (
            <Content key={index} block={block} />
          ))}
        </article>
      );
    case "agent":
      return (
        <article>
          <By name="Agent chính" at={entry.at} />
          <Markdown text={entry.text} />
        </article>
      );
    case "plan":
      return (
        <button
          type="button"
          className={css.plan}
          onClick={() => open("agent", { id: entry.id, title: entry.title, kind: "markdown", text: entry.text })}
        >
          <FileText size={18} />
          <span>
            <b>{entry.title}</b>
            <small>Mở kế hoạch</small>
          </span>
        </button>
      );
    case "work":
      return (
        <details className={css.work}>
          <summary>
            <ListTree size={16} />
            <span>{entry.summary}</span>
            {entry.at !== undefined && <time>{formatTime(entry.at)}</time>}
            <ChevronRight size={16} className={css.chevron} />
          </summary>
          <ul>
            {entry.steps.map((step) => (
              <StepRow key={step.id} step={step} />
            ))}
          </ul>
        </details>
      );
  }
});
