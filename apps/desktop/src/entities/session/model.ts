import type { Permission, Session, SessionGetResult, SessionsEvent, SessionView, Turn, TurnState } from "@/shared/api";

const ENDED: readonly TurnState[] = ["completed", "failed", "cancelled", "interrupted"];
export const isEnded = (state: TurnState): boolean => ENDED.includes(state);

export const activeTurn = (view: SessionView): Turn | undefined =>
  view.turns.findLast((turn) => !isEnded(turn.state));

export const sessionTitle = (session: Session): string => session.title ?? "Hội thoại mới";

/** Puts an older page in front of what is shown. */
export function withOlder(view: SessionView, page: SessionGetResult): SessionView {
  const { next_cursor: _used, ...rest } = view;
  const items = new Set(view.items.map((item) => item.item_id));
  const turns = new Set(view.turns.map((turn) => turn.turn_id));
  return {
    ...rest,
    items: [...page.items.filter((item) => !items.has(item.item_id)), ...view.items],
    turns: [...page.turns.filter((turn) => !turns.has(turn.turn_id)), ...view.turns],
    ...(page.next_cursor !== undefined && { next_cursor: page.next_cursor }),
  };
}

/** Keeps the list of a workspace, last used first. */
export function applySessionsEvent(sessions: Session[], event: SessionsEvent, workspaceId: string): Session[] {
  if (event.type === "session.deleted")
    return sessions.filter((session) => session.session_id !== event.data.session_id);
  if (event.type !== "session.created" && event.type !== "session.updated") return sessions;
  // Sessions of sub-agents are reached through the conversation that started them.
  if (event.data.workspace_id !== workspaceId || event.data.parent_session_id) return sessions;
  const others = sessions.filter((session) => session.session_id !== event.data.session_id);
  return [event.data, ...others].sort((a, b) => b.updated_ms - a.updated_ms);
}

/** When the agent has to ask, from the usual choice to the strictest. */
export const PERMISSIONS: readonly (readonly [Permission, string])[] = [
  ["ask_risky", "Chỉ hỏi việc rủi ro"],
  ["auto", "Tự chạy, không hỏi"],
  ["read_only", "Chỉ đọc, không sửa gì"],
];
