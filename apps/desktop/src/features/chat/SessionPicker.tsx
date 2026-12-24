import { ChevronDown, Plus } from "lucide-react";
import { useState } from "react";
import { sessionTitle, useSessionList } from "@/entities/session";
import type { Session } from "@/shared/api";
import { formatWhen } from "@/shared/lib/format";
import { useNavigation } from "@/shared/navigation";
import { IconButton } from "@/shared/ui/Button";
import { Popover, PopoverItem } from "@/shared/ui/Popover";
import css from "./SessionPicker.module.css";

export function SessionPicker({ workspaceId, current }: { workspaceId: string; current: Session | undefined }) {
  const list = useSessionList(workspaceId);
  const openSession = useNavigation((navigation) => navigation.openSession);
  const [query, setQuery] = useState("");
  const wanted = query.trim().toLocaleLowerCase("vi");
  const sessions = list.status === "ready" ? list.data : [];
  const shown = wanted
    ? sessions.filter((session) => sessionTitle(session).toLocaleLowerCase("vi").includes(wanted))
    : sessions;

  return (
    <div className={css.picker}>
      <Popover
        trigger={(props) => (
          <button type="button" className={css.current} {...props}>
            <span>{current ? sessionTitle(current) : "Hội thoại mới"}</span>
            <ChevronDown size={16} />
          </button>
        )}
      >
        {(close) => (
          <>
            <input
              className={css.search}
              type="search"
              placeholder="Tìm hội thoại"
              aria-label="Tìm hội thoại"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
            {list.status === "error" && <p className={css.none}>{list.error.message}</p>}
            {list.status === "ready" && shown.length === 0 && <p className={css.none}>Không có hội thoại nào khớp.</p>}
            {shown.map((session) => (
              <PopoverItem
                key={session.session_id}
                current={session.session_id === current?.session_id}
                onClick={() => {
                  openSession(session.session_id);
                  close();
                }}
              >
                {sessionTitle(session)}
                <span>
                  {session.active_turn_id !== undefined ? "Đang làm" : formatWhen(session.updated_ms)}
                </span>
              </PopoverItem>
            ))}
          </>
        )}
      </Popover>
      <IconButton label="Hội thoại mới" onClick={() => openSession(undefined)}>
        <Plus />
      </IconButton>
    </div>
  );
}
