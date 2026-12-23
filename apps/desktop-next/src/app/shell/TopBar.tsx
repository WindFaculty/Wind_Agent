import { Mic, SlidersHorizontal } from "lucide-react";
import { IconButton } from "@/shared/ui/Button";
import { Wind } from "@/shared/ui/Wind";
import { Notifications } from "./Notifications";
import css from "./Shell.module.css";

export function TopBar() {
  return (
    <header className={css.top}>
      <div className={css.brand}>
        <img src="./windagent.svg" alt="" />
        Wind Agent
      </div>
      <button type="button" className={css.assistant} disabled>
        <Mic size={19} />
        <b>Trợ lý ảo</b>
        <span>Host này chưa có trợ lý ảo</span>
        <Wind lines={4} className={css.wind} />
      </button>
      <IconButton label="Cài đặt: host này chưa có" disabled>
        <SlidersHorizontal />
      </IconButton>
      <Notifications />
    </header>
  );
}
