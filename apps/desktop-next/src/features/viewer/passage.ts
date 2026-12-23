import type { ChangeNote, LineRange, NoteAnchor, TextQuote } from "@/shared/api";

/** What the user has selected, and where it is inside the view. */
export interface Passage {
  quote: TextQuote;
  /** Set when the file is shown line by line. */
  range?: LineRange;
  rect: { x: number; y: number; width: number; height: number };
}

export const anchorOf = ({ quote, range }: Passage): NoteAnchor =>
  range ? { kind: "line", range } : { kind: "quote", quote };

export const anchorText = (anchor: NoteAnchor): string => {
  if (anchor.kind === "quote") return `“${anchor.quote.exact || anchor.quote.selector || ""}”`;
  const { start_line: from, end_line: to } = anchor.range;
  return from === to ? `Dòng ${from}` : `Dòng ${from} đến ${to}`;
};

/** The passage of a note as the agent receives it. `content` gives the words of a note on lines. */
export function noteQuote({ anchor }: ChangeNote, content: string): { quote: TextQuote; range?: LineRange } {
  if (anchor.kind === "quote") return { quote: anchor.quote };
  const { start_line, end_line } = anchor.range;
  const exact = content.split("\n").slice(start_line - 1, end_line).join("\n").slice(0, 2000);
  return { quote: { exact }, range: anchor.range };
}
