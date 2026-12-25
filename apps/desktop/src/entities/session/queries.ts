import { applySessionEvent, defineLive, sessionView, updateLive, useClient, useLive, type Client } from "@/shared/api";
import { applySessionsEvent, withOlder } from "./model";

export const sessionLive = defineLive({
  key: (sessionId: string) => sessionId,
  topic: (sessionId: string) => `session:${sessionId}` as const,
  load: async (client, session_id) => {
    const result = await client.session.get({ session_id });
    return { data: sessionView(result), watermark: result.watermark };
  },
  apply: applySessionEvent,
});

export const sessionListLive = defineLive({
  key: (workspaceId: string) => workspaceId,
  topic: () => "sessions" as const,
  load: async (client, workspace_id) => {
    const { items, watermark } = await client.session.list({ workspace_id, limit: 100 });
    return { data: items.filter((session) => !session.parent_session_id), watermark };
  },
  apply: applySessionsEvent,
});

export const useSession = (sessionId: string | undefined) => useLive(sessionLive, sessionId);
export const useSessionList = (workspaceId: string) => useLive(sessionListLive, workspaceId);

export async function loadOlder(client: Client, session_id: string, cursor: string): Promise<void> {
  const page = await client.session.get({ session_id, cursor });
  updateLive(client, sessionLive, session_id, (view) =>
    view.next_cursor === cursor ? withOlder(view, page) : view,
  );
}

export const useLoadOlder = () => {
  const client = useClient();
  return (sessionId: string, cursor: string) => loadOlder(client, sessionId, cursor);
};
