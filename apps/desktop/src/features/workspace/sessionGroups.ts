import type { SessionSummary } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { SessionRecord } from "../../state/sessionStore";

export type SessionGroupKey = "today" | "last7" | "older";
export type SessionStatus = "running" | "waiting" | "done" | "failed" | "interrupted";

export interface SessionRow {
  session: SessionSummary;
  depth: number;
}

export interface SessionGroup {
  key: SessionGroupKey;
  label: string;
  rows: SessionRow[];
}

const GROUP_LABELS: Record<SessionGroupKey, string> = {
  today: vi.sessions.groups.today,
  last7: vi.sessions.groups.last7,
  older: vi.sessions.groups.older,
};

export const SESSION_GROUP_ORDER: SessionGroupKey[] = ["today", "last7", "older"];

const DAY_MS = 24 * 60 * 60 * 1000;

export function sessionTimeGroup(updatedMs: number, now: number): SessionGroupKey {
  const todayStart = new Date(now);
  todayStart.setHours(0, 0, 0, 0);
  if (updatedMs >= todayStart.getTime()) return "today";
  if (updatedMs >= now - 7 * DAY_MS) return "last7";
  return "older";
}

export function relativeTime(updatedMs: number, now: number): string {
  const diff = Math.max(0, now - Number(updatedMs));
  const minutes = Math.floor(diff / 60_000);
  if (minutes < 1) return vi.time.justNow;
  if (minutes < 60) return vi.time.minutesAgo(minutes);
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return vi.time.hoursAgo(hours);
  const days = Math.floor(hours / 24);
  if (days < 7) return vi.time.daysAgo(days);
  return vi.time.date(new Date(Number(updatedMs)).toLocaleDateString("vi-VN"));
}

/** Text of the first user message in a turn (or in the session when no turn is given). */
export function promptText(
  record: SessionRecord | undefined,
  turnId?: string,
): string {
  if (!record) return "";
  const turns = turnId === undefined
    ? record.turns
    : record.turns.filter((turn) => turn.turnId === turnId);
  for (const turn of turns) {
    for (const itemId of turn.itemIds) {
      const item = record.items[itemId];
      if (item?.kind !== "user" || !item.content) continue;
      for (const block of item.content) {
        if (block.type === "text" && block.text.trim().length > 0) return block.text;
      }
    }
  }
  return "";
}

export function excerpt(text: string, max = 60): string {
  const normalized = text.trim().replace(/\s+/g, " ");
  if (normalized.length <= max) return normalized;
  return `${normalized.slice(0, max).trimEnd()}…`;
}

export function sessionTitle(
  session: SessionSummary,
  record: SessionRecord | undefined,
): string {
  const title = session.title?.trim();
  if (title) return title;
  const prompt = promptText(record);
  return prompt.length > 0 ? excerpt(prompt) : vi.session.untitled;
}

export function sessionStatus(
  session: SessionSummary,
  record: SessionRecord | undefined,
): SessionStatus {
  if (record && Object.keys(record.permissions).length > 0) return "waiting";
  if (record?.currentTurnId !== undefined) return "running";
  const lastState = session.last_turn_state ?? record?.turns.at(-1)?.state;
  if (lastState === "failed" || lastState === "failed_cleanup") {
    return "failed";
  }
  if (lastState === "interrupted") return "interrupted";
  return "done";
}

export function statusLabel(status: SessionStatus): string {
  return vi.sessions.status[status];
}

/** child session id → parent session id, from subagent_started events still in state. */
export function parentSessions(records: Record<string, SessionRecord>): Map<string, string> {
  const parents = new Map<string, string>();
  for (const record of Object.values(records)) {
    for (const item of Object.values(record.items)) {
      const child = item.subagent?.childSessionId;
      if (child) parents.set(child, record.sessionId);
    }
  }
  return parents;
}

function rowsFor(
  session: SessionSummary,
  children: Map<string, SessionSummary[]>,
  depth: number,
  rows: SessionRow[],
): void {
  rows.push({ session, depth });
  for (const child of children.get(session.session_id) ?? []) {
    rowsFor(child, children, depth + 1, rows);
  }
}

export function groupSessions(
  sessions: SessionSummary[],
  records: Record<string, SessionRecord>,
  now: number,
): SessionGroup[] {
  const parents = parentSessions(records);
  const known = new Set(sessions.map((session) => session.session_id));
  const byParent = new Map<string, SessionSummary[]>();
  const roots: SessionSummary[] = [];
  for (const session of sessions) {
    const parent = parents.get(session.session_id);
    if (parent && known.has(parent)) {
      const list = byParent.get(parent) ?? [];
      list.push(session);
      byParent.set(parent, list);
    } else {
      roots.push(session);
    }
  }
  const sortByUpdated = (left: SessionSummary, right: SessionSummary): number =>
    Number(right.updated_ms) - Number(left.updated_ms);
  roots.sort(sortByUpdated);
  for (const children of byParent.values()) children.sort(sortByUpdated);

  const groups: Record<SessionGroupKey, SessionRow[]> = {
    today: [],
    last7: [],
    older: [],
  };
  for (const root of roots) {
    rowsFor(root, byParent, 0, groups[sessionTimeGroup(Number(root.updated_ms), now)]);
  }
  return SESSION_GROUP_ORDER.map((key) => ({
    key,
    label: GROUP_LABELS[key],
    rows: groups[key],
  })).filter((group) => group.rows.length > 0);
}

export function sessionsLoadingLabel(
  index: { state: string; progress: number } | undefined,
  sessionsLoading: boolean,
  localLoading: boolean,
): string | null {
  if (index && (index.state === "rebuilding" || index.state === "running")) {
    return vi.sessions.indexingProgress(index.progress);
  }
  if (sessionsLoading || localLoading) {
    return vi.sessions.loading;
  }
  return null;
}
