import type { TextQuote } from "@/shared/api";
import type { Passage } from "./passage";

/** What a previewed page may say. */
export type FrameMessage =
  | { type: "ready"; path: string }
  | { type: "selection"; passage: Passage | undefined }
  | { type: "click"; id: string }
  | { type: "missing"; ids: string[] };

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null;
const text = (value: unknown, max: number) => (typeof value === "string" ? value.slice(0, max) : undefined);
const size = (value: unknown) => (typeof value === "number" && Number.isFinite(value) ? value : 0);

function readQuote(value: unknown): TextQuote | undefined {
  if (!isRecord(value)) return undefined;
  const exact = text(value.exact, 2000);
  if (exact === undefined) return undefined;
  const prefix = text(value.prefix, 64);
  const suffix = text(value.suffix, 64);
  const selector = text(value.selector, 1000);
  return { exact, ...(prefix && { prefix }), ...(suffix && { suffix }), ...(selector && { selector }) };
}

/** Scripts of the page itself can send anything, so only the known shape passes. */
export function readFrameMessage(data: unknown): FrameMessage | undefined {
  if (!isRecord(data)) return undefined;
  switch (data.type) {
    case "windagent.ready":
      return { type: "ready", path: text(data.path, 1000) ?? "" };
    case "windagent.selection": {
      const quote = readQuote(data.quote);
      if (!quote || !isRecord(data.rect)) return { type: "selection", passage: undefined };
      const { x, y, width, height } = data.rect;
      return { type: "selection", passage: { quote, rect: { x: size(x), y: size(y), width: size(width), height: size(height) } } };
    }
    case "windagent.highlight.click": {
      const id = text(data.id, 200);
      return id === undefined ? undefined : { type: "click", id };
    }
    case "windagent.highlight.missing":
      return Array.isArray(data.ids)
        ? { type: "missing", ids: data.ids.filter((id): id is string => typeof id === "string") }
        : undefined;
    default:
      return undefined;
  }
}
