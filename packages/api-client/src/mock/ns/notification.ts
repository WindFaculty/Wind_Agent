import { newestFirst } from "../page";
import type { Handlers } from "../server";

export const notificationHandlers = {
  "notification.list": (params, { host }) => {
    const matches = [...host.store.notifications.values()].filter(
      (entry) => !params.only_unread || !entry.read,
    );
    return {
      ...newestFirst(matches, (entry) => [entry.created_ms, entry.notification_id], params),
      unread_count: host.store.unreadCount(),
      watermark: host.bus.watermark("notification"),
    };
  },
  "notification.read": ({ notification_ids }, { host }) => {
    // Unknown ids are skipped: reading twice or after a restart is not an error.
    for (const id of notification_ids ?? host.store.notifications.keys()) {
      const entry = host.store.notifications.get(id);
      if (entry && !entry.read) host.store.changeNotification(entry, { read: true });
    }
    return { unread_count: host.store.unreadCount() };
  },
} satisfies Handlers;
