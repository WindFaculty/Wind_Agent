import { Bell } from "lucide-react";
import { useNotifications } from "@/entities/notification";
import { useClient, type Notification } from "@/shared/api";
import { formatWhen } from "@/shared/lib/format";
import { useNavigation } from "@/shared/navigation";
import { IconButton } from "@/shared/ui/Button";
import { Popover, PopoverItem } from "@/shared/ui/Popover";
import css from "./Shell.module.css";
import { placeOf } from "./target";

export function Notifications() {
  const client = useClient();
  const { go, openSession } = useNavigation();
  const list = useNotifications();
  // What was answered elsewhere no longer needs the user.
  const unread = list.filter((entry) => !entry.read && !entry.resolved).length;

  function open(entry: Notification) {
    // The list follows from the event; a failed mark only leaves the entry unread.
    if (!entry.read) client.notification.read({ notification_ids: [entry.notification_id] }).catch(() => {});
    const place = placeOf(entry.target);
    if (place?.sessionId !== undefined) openSession(place.sessionId);
    else if (place) go(place.page);
  }

  return (
    <Popover
      align="end"
      trigger={(props) => (
        <IconButton label="Thông báo" badge={unread} {...props}>
          <Bell />
        </IconButton>
      )}
    >
      {(close) => (
        <div className={css.notices}>
          {list.length === 0 && <p>Chưa có thông báo nào.</p>}
          {list.map((entry) => (
            <PopoverItem
              key={entry.notification_id}
              className={entry.read || entry.resolved ? css.seen : undefined}
              onClick={() => {
                open(entry);
                close();
              }}
            >
              {entry.title}
              {entry.body !== undefined && <span>{entry.body}</span>}
              <span>{entry.resolved ? "Đã giải quyết" : formatWhen(entry.created_ms)}</span>
            </PopoverItem>
          ))}
        </div>
      )}
    </Popover>
  );
}
