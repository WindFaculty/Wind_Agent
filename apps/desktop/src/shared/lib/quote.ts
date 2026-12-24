/** Passages of shown text, described so that they are found again after an edit. */
export interface Quote {
  exact: string;
  prefix?: string;
  suffix?: string;
}

const EXACT = 2000;
const CONTEXT = 64;
const collapse = (text: string) => text.replace(/\s+/g, " ");
/** Drops half a surrogate pair left by a cut. */
const whole = (text: string) => text.replace(/^[\uDC00-\uDFFF]|[\uD800-\uDBFF]$/g, "");

export function makeQuote(text: string, start: number, end: number): Quote | undefined {
  const all = collapse(text.slice(start, end)).trim();
  if (!all) return undefined;
  const exact = whole(all.slice(0, EXACT));
  const prefix = whole(collapse(text.slice(Math.max(0, start - 4 * CONTEXT), start)).slice(-CONTEXT));
  // What follows a cut passage is not what follows the selection.
  const suffix = exact === all ? whole(collapse(text.slice(end, end + 4 * CONTEXT)).slice(0, CONTEXT)) : "";
  return { exact, ...(prefix && { prefix }), ...(suffix && { suffix }) };
}

/** Spacing differs between a source and what is shown, so it is not compared. */
function squeeze(text: string) {
  let kept = "";
  const at: number[] = [];
  for (let index = 0; index < text.length; index++) {
    if (/\s/.test(text[index]!)) continue;
    kept += text[index];
    at.push(index);
  }
  return { kept, at };
}

/** The place whose surroundings agree most with the quote. */
export function locate(text: string, quote: Quote): { start: number; end: number } | undefined {
  const { kept, at } = squeeze(text);
  const needle = squeeze(quote.exact).kept;
  if (!needle) return undefined;
  const prefix = squeeze(quote.prefix ?? "").kept;
  const suffix = squeeze(quote.suffix ?? "").kept;
  let best: { start: number; end: number } | undefined;
  let bestScore = -1;
  for (let from = kept.indexOf(needle); from >= 0; from = kept.indexOf(needle, from + 1)) {
    const to = from + needle.length;
    let before = 0;
    while (before < prefix.length && kept[from - 1 - before] === prefix.at(-1 - before)) before++;
    let after = 0;
    while (after < suffix.length && kept[to + after] === suffix[after]) after++;
    if (before + after <= bestScore) continue;
    bestScore = before + after;
    best = { start: at[from]!, end: at[to - 1]! + 1 };
  }
  return best;
}

/** The text of an element and where each of its text nodes starts. */
export function readText(root: Node) {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const nodes: { node: Text; start: number }[] = [];
  let text = "";
  for (let node = walker.nextNode() as Text | null; node; node = walker.nextNode() as Text | null) {
    nodes.push({ node, start: text.length });
    // Blocks follow each other without a space in between; keep their words apart.
    text += `${node.data}\n`;
  }
  return { text, nodes };
}

export function rangeAt({ nodes }: ReturnType<typeof readText>, { start, end }: { start: number; end: number }): Range {
  const range = document.createRange();
  const first = nodes.findLast((entry) => entry.start <= start)!;
  const last = nodes.findLast((entry) => entry.start < end)!;
  range.setStart(first.node, Math.min(start - first.start, first.node.length));
  range.setEnd(last.node, Math.min(end - last.start, last.node.length));
  return range;
}

export function quoteOf(root: Node, range: Range): Quote | undefined {
  const { text, nodes } = readText(root);
  let start: number | undefined;
  let end = 0;
  for (const entry of nodes) {
    if (!range.intersectsNode(entry.node)) continue;
    start ??= entry.start + (entry.node === range.startContainer ? range.startOffset : 0);
    end = entry.start + (entry.node === range.endContainer ? range.endOffset : entry.node.length);
  }
  return start === undefined ? undefined : makeQuote(text, start, end);
}
