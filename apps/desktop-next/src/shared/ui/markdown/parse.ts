/** A small Markdown subset, parsed to data so that no HTML from a model is ever injected. */
export type Inline =
  | { type: "text"; text: string }
  | { type: "code"; text: string }
  | { type: "strong" | "em"; children: Inline[] }
  | { type: "link"; href: string; children: Inline[] };

export type Block =
  | { type: "heading"; level: number; children: Inline[] }
  | { type: "paragraph"; children: Inline[] }
  | { type: "list"; ordered: boolean; start: number; items: Inline[][] }
  | { type: "table"; head: Inline[][]; rows: Inline[][][] }
  | { type: "quote"; children: Block[] }
  | { type: "code"; language: string; text: string };

const INLINE = /`([^`]+)`|\*\*(.+?)\*\*|\*([^*\s][^*]*)\*|\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/;

export function parseInline(source: string): Inline[] {
  const out: Inline[] = [];
  let rest = source;
  for (let match = INLINE.exec(rest); match; match = INLINE.exec(rest)) {
    const [whole, code, strong, em, label, href] = match;
    if (match.index > 0) out.push({ type: "text", text: rest.slice(0, match.index) });
    if (code !== undefined) out.push({ type: "code", text: code });
    else if (strong !== undefined) out.push({ type: "strong", children: parseInline(strong) });
    else if (em !== undefined) out.push({ type: "em", children: parseInline(em) });
    else if (label !== undefined && href !== undefined)
      out.push({ type: "link", href, children: parseInline(label) });
    rest = rest.slice(match.index + whole.length);
  }
  if (rest) out.push({ type: "text", text: rest });
  return out;
}

const HEADING = /^(#{1,6})\s+(.*)$/;
const BULLET = /^\s*[-*]\s+/;
const NUMBER = /^\s*(\d+)[.)]\s+/;
const QUOTE = /^>\s?/;
const RULE = /^\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;

const cells = (line: string): Inline[][] =>
  line.trim().replace(/^\||\|$/g, "").split("|").map((cell) => parseInline(cell.trim()));

export function parseMarkdown(source: string): Block[] {
  const lines = source.split(/\r?\n/);
  const blocks: Block[] = [];
  let at = 0;
  const line = () => lines[at] ?? "";
  const isTable = () => line().includes("|") && (lines[at + 1] ?? "").includes("-") && RULE.test(lines[at + 1] ?? "");
  /** Takes lines while they match, without the marker. */
  const take = (marker: RegExp): string[] => {
    const taken: string[] = [];
    for (; at < lines.length && marker.test(line()); at++) taken.push(line().replace(marker, ""));
    return taken;
  };
  const startsBlock = () =>
    line().startsWith("```") || [HEADING, BULLET, NUMBER, QUOTE].some((marker) => marker.test(line())) || isTable();

  while (at < lines.length) {
    const heading = HEADING.exec(line());
    if (!line().trim()) at++;
    else if (line().startsWith("```")) {
      const language = line().slice(3).trim();
      const code: string[] = [];
      for (at++; at < lines.length && !line().startsWith("```"); at++) code.push(line());
      at++;
      blocks.push({ type: "code", language, text: code.join("\n") });
    } else if (heading) {
      blocks.push({ type: "heading", level: heading[1]?.length ?? 1, children: parseInline(heading[2] ?? "") });
      at++;
    } else if (BULLET.test(line())) {
      blocks.push({ type: "list", ordered: false, start: 1, items: take(BULLET).map(parseInline) });
    } else if (NUMBER.test(line())) {
      const start = Number(NUMBER.exec(line())?.[1] ?? 1);
      blocks.push({ type: "list", ordered: true, start, items: take(NUMBER).map(parseInline) });
    } else if (QUOTE.test(line())) {
      blocks.push({ type: "quote", children: parseMarkdown(take(QUOTE).join("\n")) });
    } else if (isTable()) {
      const head = cells(line());
      const rows: Inline[][][] = [];
      for (at += 2; at < lines.length && line().includes("|"); at++) rows.push(cells(line()));
      blocks.push({ type: "table", head, rows });
    } else {
      const text = [line().trim()];
      for (at++; at < lines.length && line().trim() && !startsBlock(); at++) text.push(line().trim());
      blocks.push({ type: "paragraph", children: parseInline(text.join(" ")) });
    }
  }
  return blocks;
}
