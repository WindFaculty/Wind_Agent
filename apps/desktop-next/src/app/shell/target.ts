import type { NotificationTarget } from "@/shared/api";
import type { PageId } from "@/shared/navigation";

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
