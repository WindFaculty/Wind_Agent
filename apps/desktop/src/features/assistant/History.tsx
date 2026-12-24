import { useEffect, useRef, type ReactNode } from "react";
import type { AssistantView } from "@/entities/assistant";
import type { AssistantSpeaker } from "@/shared/api";
import { useNow } from "@/shared/lib/clock";
import { formatWhen } from "@/shared/lib/format";
import { Markdown } from "@/shared/ui/markdown/Markdown";
import css from "./Assistant.module.css";

const NAMES: Record<AssistantSpeaker, string> = { user: "Bạn", assistant: "Trợ lý" };

/** Scrolls as one with what stands above it, and follows new words while the reader is at the end. */
export function History({ view: { history, saying }, children }: { view: AssistantView; children: ReactNode }) {
  const now = useNow();
  const box = useRef<HTMLDivElement>(null);
  const atEnd = useRef(false);
  useEffect(() => {
    if (atEnd.current) box.current?.scrollTo({ top: box.current.scrollHeight });
  }, [history, saying]);
  const coming = (Object.keys(NAMES) as AssistantSpeaker[]).flatMap((speaker) => {
    const text = saying[speaker];
    return text ? [{ speaker, text }] : [];
  });

  return (
    <div
      ref={box}
      className={css.scroll}
      onScroll={({ currentTarget: el }) => {
        atEnd.current = el.scrollHeight - el.scrollTop - el.clientHeight < 60;
      }}
    >
      {children}
      <div className={css.log} aria-label="Lịch sử với trợ lý ảo">
        {history.length === 0 && coming.length === 0 && <p>Chưa nói gì với trợ lý.</p>}
        {history.map(({ entry_id, speaker, text, at_ms }) => (
          <article key={entry_id} data-speaker={speaker}>
            <small>
              {NAMES[speaker]}, {formatWhen(at_ms, now)}
            </small>
            {speaker === "user" ? <p>{text}</p> : <Markdown text={text} />}
          </article>
        ))}
        {coming.map(({ speaker, text }) => (
          <article key={speaker} data-speaker={speaker}>
            <small>{NAMES[speaker]}</small>
            <p>{text}</p>
          </article>
        ))}
      </div>
    </div>
  );
}
