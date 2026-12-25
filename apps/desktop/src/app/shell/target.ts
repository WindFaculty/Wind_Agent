import type { Client, Notification, NotificationTarget } from "@/shared/api";
import { useNavigation, type PageId } from "@/shared/navigation";

/** Page that shows what a notification is about, and the conversation when there is one. */
export function placeOf(target: NotificationTarget | undefined): { page: PageId; sessionId?: string } | undefined {
  switch (target?.type) {
    case "session":
      return { page: "agent", sessionId: target.session_id };
    case "approval":
      return { page: "agent", ...(target.session_id !== undefined && { sessionId: target.session_id }) };
    case "worker":
      return { page: "manage" };
    case "provider":
      return { page: "gateway" };
    case "machine":
      return { page: "machines" };
    case "file":
      return { page: "files" };
    default:
      return undefined;
  }
}

/** Shows what a notification is about, in its own project, and marks it read. */
export function openNotification(client: Client, entry: Notification): void {
  // The list follows from the event; a failed mark only leaves the entry unread.
  if (!entry.read) client.notification.read({ notification_ids: [entry.notification_id] }).catch(() => {});
  const place = placeOf(entry.target);
  if (!place) return;
  const { workspaceId, openWorkspace, openSession, go } = useNavigation.getState();
  if (entry.workspace_id !== undefined && entry.workspace_id !== workspaceId) openWorkspace(entry.workspace_id);
  if (place.sessionId !== undefined) openSession(place.sessionId);
  else go(place.page);
}
