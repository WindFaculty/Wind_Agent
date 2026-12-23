import { defineLive, useClient, useLive } from "@/shared/api";
import { applyAssistantEvent, type AssistantView } from "./model";

export type { AssistantView } from "./model";

const PAGE = 50;

export const assistantLive = defineLive<null, AssistantView, "assistant">({
  key: () => "",
  topic: () => "assistant",
  load: async (client) => {
    // The first watermark is the oldest, and applying an event twice changes nothing.
    const { status, watermark } = await client.assistant.status();
    const { items } = await client.assistant.history.list({ limit: PAGE });
    const history = items.toSorted((a, b) => a.entry_id - b.entry_id);
    return { data: { status, history, saying: {}, interruptions: 0 }, watermark };
  },
  apply: applyAssistantEvent,
});

/** The virtual assistant; undefined until it is known, or when the host has none. */
export function useAssistant(): AssistantView | undefined {
  const client = useClient();
  const state = useLive(assistantLive, client.supports("assistant.status") ? null : undefined);
  return state.status === "ready" ? state.data : undefined;
}
