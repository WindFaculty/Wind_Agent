import type { AssistantEvent, AssistantHistoryEntry, AssistantSpeaker, AssistantStatus } from "@/shared/api";

export interface AssistantView {
  status: AssistantStatus;
  /** Oldest first. */
  history: AssistantHistoryEntry[];
  /** Words that are still coming. */
  saying: Partial<Record<AssistantSpeaker, string>>;
  /** Grows each time the user speaks over the assistant. */
  interruptions: number;
}

export function applyAssistantEvent(view: AssistantView, event: AssistantEvent): AssistantView {
  switch (event.type) {
    case "status.changed":
      return { ...view, status: event.data };
    case "history.added": {
      const { [event.data.speaker]: _said, ...saying } = view.saying;
      return view.history.some((entry) => entry.entry_id === event.data.entry_id)
        ? view
        : { ...view, saying, history: [...view.history, event.data] };
    }
    case "transcript.updated":
      return { ...view, saying: { ...view.saying, [event.data.speaker]: event.data.text } };
    case "turn.completed":
      return { ...view, saying: {} };
    case "audio.interrupted":
      return { ...view, interruptions: view.interruptions + 1 };
    case "confirm.requested":
      return { ...view, status: { ...view.status, pending_confirm: event.data } };
    case "confirm.resolved": {
      if (view.status.pending_confirm?.confirm_id !== event.data.confirm_id) return view;
      const { pending_confirm: _done, ...status } = view.status;
      return { ...view, status };
    }
    default:
      return view;
  }
}
