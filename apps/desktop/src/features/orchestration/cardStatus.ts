import { vi } from "../../i18n/vi";
import type { Tone } from "./labels";

/** Worker card statuses written through `orch_note` as `[status:<state>] …`. */
export const CARD_STATUSES = ["todo", "in-progress", "in-review", "completed"] as const;
export type CardStatus = (typeof CARD_STATUSES)[number];

const CARD_STATUS_PATTERN = /^\[status:(todo|in-progress|in-review|completed)\]\s*([\s\S]*)$/;

/** Splits a task note into its optional card status and the remaining text. */
export function parseCardStatus(note?: string): { status?: CardStatus; text: string } {
  if (!note) return { text: "" };
  const match = CARD_STATUS_PATTERN.exec(note);
  if (!match) return { text: note };
  return { status: match[1] as CardStatus, text: match[2] ?? "" };
}

export function cardStatusLabel(status: CardStatus): string {
  return vi.orchestration.cardStatus[status];
}

export function cardStatusTone(status: CardStatus): Tone {
  switch (status) {
    case "todo":
      return "muted";
    case "in-progress":
      return "accent";
    case "in-review":
      return "warn";
    case "completed":
      return "success";
    default:
      return "muted";
  }
}
