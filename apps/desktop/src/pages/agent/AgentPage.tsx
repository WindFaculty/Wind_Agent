import { PanelRightOpen } from "lucide-react";
import { useState } from "react";
import { ChatPanel } from "@/features/chat";
import { PlanPanel } from "@/features/plan";
import { Viewer } from "@/features/viewer";
import { useDocs } from "@/entities/document";
import { useMedia } from "@/shared/lib/useMedia";
import { IconButton } from "@/shared/ui/Button";
import { Columns } from "@/shared/ui/Columns";
import { Segmented } from "@/shared/ui/Segmented";
import css from "./AgentPage.module.css";

type Part = "chat" | "view" | "plan";
const PARTS = [
  ["chat", "Trò chuyện"],
  ["view", "Xem"],
  ["plan", "Kế hoạch"],
] as const;

/** Chat, viewer and plan side by side; one at a time when the window is narrow. */
export function AgentPage({ workspaceId }: { workspaceId: string }) {
  const narrow = useMedia("(max-width: 1000px)");
  const [planOpen, setPlanOpen] = useState(true);
  const [part, setPart] = useState<Part>("chat");
  const current = useDocs((docs) => docs.areas.agent.current);
  const [shown, setShown] = useState(current);
  // Opening something from the chat or the plan brings the viewer forward.
  if (current !== shown) {
    setShown(current);
    if (current !== undefined) setPart("view");
  }

  if (narrow)
    return (
      <div className={css.narrow}>
        <Segmented label="Phần đang xem" value={part} options={PARTS} onChange={setPart} />
        {part === "chat" ? <ChatPanel workspaceId={workspaceId} /> : part === "view" ? <Viewer area="agent" /> : <PlanPanel />}
      </div>
    );

  return (
    <div className={css.wide}>
      <Columns
        id={planOpen ? "agent" : "agent-no-plan"}
        columns={[
          { id: "chat", size: "34%", min: 330, content: <ChatPanel workspaceId={workspaceId} /> },
          { id: "view", min: 320, content: <Viewer area="agent" /> },
          ...(planOpen
            ? [{ id: "plan", size: 304, min: 260, content: <PlanPanel onCollapse={() => setPlanOpen(false)} /> }]
            : []),
        ]}
      />
      {!planOpen && (
        <IconButton label="Mở khung kế hoạch" className={css.reopen} onClick={() => setPlanOpen(true)}>
          <PanelRightOpen />
        </IconButton>
      )}
    </div>
  );
}
