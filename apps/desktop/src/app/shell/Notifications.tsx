import { Bell } from "lucide-react";
import { useNotifications } from "@/entities/notification";
import { useClient } from "@/shared/api";
import { formatWhen } from "@/shared/lib/format";
import { IconButton } from "@/shared/ui/Button";
import { Popover, PopoverItem } from "@/shared/ui/Popover";
import css from "./Shell.module.css";
import { openNotification } from "./target";

export function Notifications() {
  const client = useClient();
  const list = useNotifications();
  // What was answered elsewhere no longer needs the user.
  const unread = list.filter((entry) => !entry.read && !entry.resolved).length;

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
                openNotification(client, entry);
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
