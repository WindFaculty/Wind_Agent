import type { Notification, NotificationEvent } from "@/shared/api";

/** Newest first; an update keeps its place. */
export function applyNotificationEvent(list: Notification[], event: NotificationEvent): Notification[] {
  if (event.type !== "notification.added" && event.type !== "notification.updated") return list;
  const at = list.findIndex((entry) => entry.notification_id === event.data.notification_id);
  if (at >= 0) return list.with(at, event.data);
  // An update of an entry on a page that is not loaded changes nothing here.
  return event.type === "notification.added" ? [event.data, ...list] : list;
}
