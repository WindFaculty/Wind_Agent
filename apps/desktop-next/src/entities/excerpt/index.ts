import { create } from "zustand";
import type { ContentBlock, LineRange, TextQuote } from "@/shared/api";

/** A passage the user picked for the main agent. It waits in the message box, so it is seen before it is sent. */
export interface Excerpt {
  id: string;
  path: string;
  quote: TextQuote;
  range?: LineRange;
  /** What the user wrote about it. */
  note?: string;
}

interface Excerpts {
  items: Excerpt[];
  add(excerpt: Omit<Excerpt, "id">): void;
  remove(id: string): void;
  clear(ids: readonly string[]): void;
}

export const useExcerpts = create<Excerpts>()((set) => ({
  items: [],
  add: (excerpt) => set(({ items }) => ({ items: [...items, { ...excerpt, id: crypto.randomUUID() }] })),
  remove: (id) => set(({ items }) => ({ items: items.filter((item) => item.id !== id) })),
  clear: (ids) => set(({ items }) => ({ items: items.filter((item) => !ids.includes(item.id)) })),
}));

export const excerptBlocks = ({ path, quote, range, note }: Excerpt): ContentBlock[] => [
  ...(note ? [{ type: "text" as const, text: note }] : []),
  { type: "quote", path, quote, ...(range && { range }) },
];

/** An image or an empty element has no words, only a place. */
export const quoteText = (quote: TextQuote): string => quote.exact || `Phần tử ${quote.selector ?? "trên trang"}`;
