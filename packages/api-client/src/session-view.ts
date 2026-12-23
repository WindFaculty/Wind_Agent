import type { TopicEvent } from "./events";
import type { ModelCall, RoutingDecision, SessionEvent, SessionGetResult, Spec } from "./generated/types";

/** What a session screen shows. */
export interface SessionView extends Omit<SessionGetResult, "watermark"> {
  spec?: Spec;
  /** The model call in progress; not part of the history. */
  model_call?: ModelCall;
  routing?: RoutingDecision;
}

export function sessionView(snapshot: SessionGetResult): SessionView {
  const { session, items, turns, todos, next_cursor } = snapshot;
  return { session, items, turns, todos, ...(next_cursor !== undefined && { next_cursor }) };
}

function replace<T>(list: T[], at: number, entry: T): T[] {
  const copy = list.slice();
  copy[at] = entry;
  return copy;
}

/** Replaces the entry with the same key, or appends it. */
function upsert<T>(list: T[], entry: T, key: (entry: T) => string): T[] {
  const at = list.findIndex((other) => key(other) === key(entry));
  return at < 0 ? [...list, entry] : replace(list, at, entry);
}

/** Replaces one item. Events of items on a page that is not loaded change nothing. */
function change(
  view: SessionView,
  itemId: string,
  next: (item: SessionView["items"][number]) => SessionView["items"][number],
): SessionView {
  const at = view.items.findIndex((item) => item.item_id === itemId);
  const item = view.items[at];
  return item ? { ...view, items: replace(view.items, at, next(item)) } : view;
}

/**
 * Applies one event of `session:<id>` without changing the input. A snapshot plus
 * the events after its watermark equals a later snapshot.
 */
export function applySessionEvent(
  view: SessionView,
  event: SessionEvent | TopicEvent<`session:${string}`>,
): SessionView {
  switch (event.type) {
    case "session.updated":
      return { ...view, session: event.data };
    case "turn.updated":
      return { ...view, turns: upsert(view.turns, event.data, (turn) => turn.turn_id) };
    case "item.added":
      return { ...view, items: upsert(view.items, event.data, (item) => item.item_id) };
    case "item.updated":
      return change(view, event.data.item_id, () => event.data);
    case "item.text":
      return change(view, event.data.item_id, (item) =>
        item.body.type === "assistant_message" || item.body.type === "reasoning"
          ? { ...item, body: { ...item.body, text: item.body.text + event.data.text } }
          : item,
      );
    case "item.removed": {
      const removed = new Set(event.data.item_ids);
      return { ...view, items: view.items.filter((item) => !removed.has(item.item_id)) };
    }
    case "todo.updated":
      return { ...view, todos: event.data.todos };
    case "spec.updated":
      return { ...view, spec: event.data };
    case "model_call.updated":
      return { ...view, model_call: event.data };
    case "routing.decided":
      return { ...view, routing: event.data };
    default:
      // A newer host may send types this build does not know.
      return view;
  }
}
