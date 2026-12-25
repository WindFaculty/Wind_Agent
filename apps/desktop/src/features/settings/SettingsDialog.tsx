import { useState, type ComponentType } from "react";
import { Dialog } from "@/shared/ui/Dialog";
import { Tabs } from "@/shared/ui/Page";
import { General } from "./General";
import { Hooks } from "./Hooks";
import { McpServers } from "./McpServers";
import { Memory } from "./Memory";
import { Schedules } from "./Schedules";
import { Skills } from "./Skills";
import css from "./Settings.module.css";

const TABS = [
  ["general", "Chung"],
  ["skills", "Skill"],
  ["mcp", "MCP"],
  ["hooks", "Hook"],
  ["memory", "Bộ nhớ"],
  ["schedules", "Lịch chạy"],
] as const;
type TabId = (typeof TABS)[number][0];

const SECTIONS: Record<TabId, ComponentType<{ workspaceId: string | undefined; onClose(): void }>> = {
  general: General,
  skills: Skills,
  mcp: McpServers,
  hooks: Hooks,
  memory: Memory,
  schedules: Schedules,
};

export function SettingsDialog({ workspaceId, onClose }: { workspaceId: string | undefined; onClose(): void }) {
  const [tab, setTab] = useState<TabId>("general");
  const Section = SECTIONS[tab];
  return (
    <Dialog wide title="Cài đặt" onClose={onClose}>
      <Tabs label="Mục cài đặt" value={tab} options={TABS} onChange={setTab} />
      <div className={css.body}>
        <Section workspaceId={workspaceId} onClose={onClose} />
      </div>
    </Dialog>
  );
}
