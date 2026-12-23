import { useState } from "react";
import { Dialog } from "@/shared/ui/Dialog";
import { Tabs } from "@/shared/ui/Page";
import { General } from "./General";
import { McpServers } from "./McpServers";
import { Skills } from "./Skills";
import css from "./Settings.module.css";

const TABS = [
  ["general", "Chung"],
  ["skills", "Skill"],
  ["mcp", "MCP"],
] as const;
type TabId = (typeof TABS)[number][0];

export function SettingsDialog({ workspaceId, onClose }: { workspaceId: string | undefined; onClose(): void }) {
  const [tab, setTab] = useState<TabId>("general");
  return (
    <Dialog wide title="Cài đặt" onClose={onClose}>
      <Tabs label="Mục cài đặt" value={tab} options={TABS} onChange={setTab} />
      <div className={css.body}>
        {tab === "general" ? <General /> : tab === "skills" ? <Skills workspaceId={workspaceId} /> : <McpServers />}
      </div>
    </Dialog>
  );
}
