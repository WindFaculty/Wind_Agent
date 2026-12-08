import type { ChangeSetSummary, SessionSummary } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { SessionRecord } from "../../state/sessionStore";
import { excerpt, promptText, sessionTitle } from "../workspace/sessionGroups";
import { sourceLabel } from "./stateLabels";

export interface ReviewTurnGroup {
  key: string;
  sessionId?: string;
  turnId?: string;
  title: string;
  createdMs: number;
  sources: string[];
  changesets: ChangeSetSummary[];
}

export interface ReviewSessionGroup {
  key: string;
  sessionId?: string;
  title: string;
  turns: ReviewTurnGroup[];
}

/** Prompt excerpt for a review turn; never a raw turn id. */
export function reviewTurnTitle(
  record: SessionRecord | undefined,
  turnId: string | undefined,
  fallback: string = vi.review.promptFallback,
): string {
  if (turnId === undefined) return fallback;
  const prompt = promptText(record, turnId);
  return prompt.length > 0 ? excerpt(prompt) : fallback;
}

export function groupReviewSummaries(
  summaries: ChangeSetSummary[],
  sessions: SessionSummary[],
  records: Record<string, SessionRecord>,
): ReviewSessionGroup[] {
  const sessionsById = new Map(sessions.map((session) => [session.session_id, session]));
  const groups = new Map<string, ReviewSessionGroup>();
  const sorted = [...summaries].sort(
    (left, right) => Number(right.created_ms) - Number(left.created_ms),
  );
  for (const summary of sorted) {
    const sessionKey = summary.session_id ?? "";
    const turnKey = summary.turn_id ?? "";
    const key = `${sessionKey}|${turnKey}`;
    let sessionGroup = groups.get(sessionKey);
    if (!sessionGroup) {
      const sessionSummary = summary.session_id
        ? sessionsById.get(summary.session_id)
        : undefined;
      const record = summary.session_id ? records[summary.session_id] : undefined;
      sessionGroup = {
        key: sessionKey,
        ...(summary.session_id === undefined ? {} : { sessionId: summary.session_id }),
        title: sessionSummary
          ? sessionTitle(sessionSummary, record)
          : vi.review.unknownSession,
        turns: [],
      };
      groups.set(sessionKey, sessionGroup);
    }
    let turnGroup = sessionGroup.turns.find((turn) => turn.key === key);
    if (!turnGroup) {
      const record = summary.session_id ? records[summary.session_id] : undefined;
      const prompt = promptText(record, summary.turn_id);
      turnGroup = {
        key,
        ...(summary.session_id === undefined ? {} : { sessionId: summary.session_id }),
        ...(summary.turn_id === undefined ? {} : { turnId: summary.turn_id }),
        title: prompt.length > 0 ? excerpt(prompt) : vi.review.promptFallback,
        createdMs: Number(summary.created_ms),
        sources: [],
        changesets: [],
      };
      sessionGroup.turns.push(turnGroup);
    }
    turnGroup.createdMs = Math.max(turnGroup.createdMs, Number(summary.created_ms));
    const label = sourceLabel(summary.source);
    if (!turnGroup.sources.includes(label)) turnGroup.sources.push(label);
    turnGroup.changesets.push(summary);
  }
  for (const group of groups.values()) {
    group.turns.sort((left, right) => right.createdMs - left.createdMs);
  }
  return [...groups.values()].sort((left, right) => {
    const leftTime = left.turns[0]?.createdMs ?? 0;
    const rightTime = right.turns[0]?.createdMs ?? 0;
    return rightTime - leftTime;
  });
}
