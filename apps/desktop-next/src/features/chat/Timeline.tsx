import { ChevronRight, FileText, ListTree } from "lucide-react";
import { memo, useEffect, useState } from "react";
import { useDocs } from "@/entities/document";
import { useClient, type ContentBlock } from "@/shared/api";
import { cx } from "@/shared/lib/cx";
import { baseName, formatTime } from "@/shared/lib/format";
import { Markdown } from "@/shared/ui/markdown/Markdown";
import css from "./Timeline.module.css";
import type { Entry, Step } from "./entries";

type ImageBlock = Extract<ContentBlock, { type: "image" }>;

function Picture({ block }: { block: ImageBlock }) {
  const client = useClient();
  const { source } = block;
  const [url, setUrl] = useState(source.kind === "inline" ? `data:${block.media_type};base64,${source.base64}` : undefined);
  const blobId = source.kind === "blob" ? source.blob_id : undefined;
  useEffect(() => {
    if (blobId === undefined) return;
    const abort = new AbortController();
    client.blob.read({ blob_id: blobId }, { signal: abort.signal }).then(
      (blob) => {
        // An incomplete picture shows as broken; its text says what it is.
        if (blob.encoding === "base64" && blob.next_offset === undefined)
          setUrl(`data:${block.media_type};base64,${blob.data}`);
      },
      () => {},
    );
    return () => abort.abort();
  }, [client, blobId, block.media_type]);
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
        <button type="button" onClick={() => open({ id: output, title: step.text, kind: "blob", blobId: output })}>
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
          onClick={() => open({ id: entry.id, title: entry.title, kind: "markdown", text: entry.text })}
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
