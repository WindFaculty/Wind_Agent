import { defineLive, useLive, type Notification } from "@/shared/api";
import { applyNotificationEvent } from "./model";

const notificationsLive = defineLive<null, Notification[], "notification">({
  key: () => "",
  topic: () => "notification",
  load: async (client) => {
    const { items, watermark } = await client.notification.list({ limit: 50 });
    return { data: items, watermark };
  },
  apply: applyNotificationEvent,
});

const NONE: never[] = [];

export function useNotifications(): Notification[] {
  const state = useLive(notificationsLive, null);
  return state.status === "ready" ? state.data : NONE;
}
