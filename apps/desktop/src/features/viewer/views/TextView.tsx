import { useEffect, useMemo, useRef } from "react";
import type { ChangeNote } from "@/shared/api";
import { cx } from "@/shared/lib/cx";
import { parseCsv } from "@/shared/lib/csv";
import { locate, quoteOf, rangeAt, readText } from "@/shared/lib/quote";
import { Markdown } from "@/shared/ui/markdown/Markdown";
import css from "../Viewer.module.css";
import type { FileKind } from "../kind";
import type { ViewProps } from "./types";

/** All views paint into one named highlight; the browser has one per name. */
const paint = (): Highlight | undefined => {
  if (!CSS.highlights) return undefined;
  let marks = CSS.highlights.get("note");
  if (!marks) CSS.highlights.set("note", (marks = new Highlight()));
  return marks;
};

const lineOf = (node: Node): number | undefined => {
  const line = (node instanceof Element ? node : node.parentElement)?.closest<HTMLElement>("[data-line]")?.dataset.line;
  return line === undefined ? undefined : Number(line);
};

function Code({ text, notes }: { text: string; notes: readonly ChangeNote[] }) {
  const marked = new Set<number>();
  for (const { anchor } of notes)
    if (anchor.kind === "line")
      for (let line = anchor.range.start_line; line <= anchor.range.end_line; line++) marked.add(line);
  return (
    <div className={css.code}>
      {text.split("\n").map((line, index) => (
        <div key={index} data-line={index + 1} className={cx(marked.has(index + 1) && css.marked)}>
          {line || "\u200b"}
        </div>
      ))}
    </div>
  );
}

function Table({ text }: { text: string }) {
  const [head = [], ...rows] = useMemo(() => parseCsv(text), [text]);
  return (
    <table className={css.table}>
      <thead>
        <tr>
          {head.map((cell, index) => (
            <th key={index}>{cell}</th>
          ))}
        </tr>
      </thead>
      <tbody>
        {rows.map((row, index) => (
          <tr key={index}>
            {row.map((cell, column) => (
              <td key={column}>{cell}</td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/** Markdown as a document, CSV as a table, anything else line by line. */
export function TextView({ kind, text, notes, reveal, onSelect }: ViewProps & { kind: FileKind; text: string }) {
  const box = useRef<HTMLDivElement>(null);
  const places = useRef(new Map<string, Range>());

  useEffect(() => {
    const marks = paint();
    const found = new Map<string, Range>();
    if (box.current) {
      const shown = readText(box.current);
      for (const { note_id, anchor } of notes) {
        const span = anchor.kind === "quote" ? locate(shown.text, anchor.quote) : undefined;
        if (span) found.set(note_id, rangeAt(shown, span));
      }
    }
    places.current = found;
    for (const range of found.values()) marks?.add(range);
    return () => {
      for (const range of found.values()) marks?.delete(range);
    };
  }, [notes, text, kind]);

  useEffect(() => {
    if (!reveal) return;
    const anchor = notes.find((note) => note.note_id === reveal.id)?.anchor;
    const target =
      anchor?.kind === "line"
        ? box.current?.querySelector(`[data-line="${anchor.range.start_line}"]`)
        : places.current.get(reveal.id)?.startContainer.parentElement;
    target?.scrollIntoView({ block: "center", behavior: "smooth" });
    // Notes that change later must not scroll the page again.
  }, [reveal]);

  const select = useRef(onSelect);
  select.current = onSelect;
  useEffect(() => {
    const report = () => {
      const root = box.current;
      const selection = document.getSelection();
      const range = selection && selection.rangeCount > 0 && !selection.isCollapsed ? selection.getRangeAt(0) : undefined;
      if (!root || !range || !root.contains(range.commonAncestorContainer)) return select.current(undefined);
      const quote = quoteOf(root, range);
      if (!quote) return select.current(undefined);
      const start_line = lineOf(range.startContainer);
      const end_line = lineOf(range.endContainer);
      const frame = root.parentElement!.getBoundingClientRect();
      const { x, y, width, height } = range.getBoundingClientRect();
      select.current({
        quote,
        rect: { x: x - frame.x, y: y - frame.y, width, height },
        ...(start_line !== undefined && end_line !== undefined && { range: { start_line, end_line } }),
      });
    };
    document.addEventListener("selectionchange", report);
    return () => document.removeEventListener("selectionchange", report);
  }, []);

  return (
    <div ref={box} className={css.text} onScroll={() => onSelect(undefined)}>
      {kind === "markdown" ? <Markdown page text={text} /> : kind === "csv" ? <Table text={text} /> : <Code text={text} notes={notes} />}
    </div>
  );
}
