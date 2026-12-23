import { Mic, SlidersHorizontal } from "lucide-react";
import { useState } from "react";
import { useAssistant } from "@/entities/assistant";
import { callPartner, useCalls } from "@/entities/call";
import { SettingsDialog } from "@/features/settings";
import { useSupports, type Workspace } from "@/shared/api";
import { IconButton } from "@/shared/ui/Button";
import { Wind } from "@/shared/ui/Wind";
import { Notifications } from "./Notifications";
import { ProjectPicker } from "./ProjectPicker";
import css from "./Shell.module.css";

function AssistantBar({ open, onToggle }: { open: boolean; onToggle(): void }) {
  const supported = useSupports("assistant.status");
  const assistant = useAssistant();
  const { active, paused } = useCalls();
  const own = active?.target.kind === "assistant";
  const words = !supported
    ? "Host này chưa có trợ lý ảo"
    : assistant?.status.pending_confirm
      ? "Đang chờ bạn đồng ý một việc"
      : own
        ? "Đang nghe bạn"
        : active && paused
          ? `Tạm dừng, ${callPartner(active).toLowerCase()} đang nghe`
          : "Hỏi nhanh, xem màn hình, điều khiển máy";
  return (
    <button type="button" className={css.assistant} disabled={!supported} aria-expanded={open} onClick={onToggle}>
      <Mic size={19} />
      <b>Trợ lý ảo</b>
      <span>{words}</span>
      <Wind live={own} lines={4} className={css.wind} />
    </button>
  );
}

interface Props {
  workspaces: Workspace[];
  current: Workspace | undefined;
  assistantOpen: boolean;
  onAssistant(): void;
}

export function TopBar({ workspaces, current, assistantOpen, onAssistant }: Props) {
  const [settings, setSettings] = useState(false);
  return (
    <header className={css.top}>
      <div className={css.brand}>
        <img src="./windagent.svg" alt="" />
        Wind Agent
      </div>
      <ProjectPicker workspaces={workspaces} current={current} />
      <AssistantBar open={assistantOpen} onToggle={onAssistant} />
      <IconButton label="Cài đặt" onClick={() => setSettings(true)}>
        <SlidersHorizontal />
      </IconButton>
      <Notifications />
      {settings && <SettingsDialog workspaceId={current?.workspace_id} onClose={() => setSettings(false)} />}
    </header>
  );
}
