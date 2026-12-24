import { useCallback, useEffect, useState, type ReactNode } from "react";
import { AgentPage } from "@/pages/agent";
import { MachinesPage } from "@/pages/machines";
import { FilesPage } from "@/pages/files";
import { GatewayPage } from "@/pages/gateway";
import { ManagePage } from "@/pages/manage";
import { useCallAudio } from "@/entities/call";
import { pickWorkspace, useWorkspaces } from "@/entities/workspace";
import { AssistantDrawer } from "@/features/assistant";
import { useClient, type Notification } from "@/shared/api";
import { useNavigation, type PageId } from "@/shared/navigation";
import { desktop } from "@/shared/platform/desktop";
import { Button } from "@/shared/ui/Button";
import { Empty, Pane } from "@/shared/ui/Pane";
import { Rail } from "./Rail";
import { Scene } from "./Scene";
import css from "./Shell.module.css";
import { StatusBar } from "./StatusBar";
import { openNotification } from "./target";
import { TopBar } from "./TopBar";

/** Pages about a project. The Gateway serves them all, so it opens without one. */
const PROJECT_PAGES: Record<Exclude<PageId, "gateway">, (workspaceId: string) => ReactNode> = {
  files: (workspaceId) => <FilesPage key={workspaceId} workspaceId={workspaceId} />,
  agent: (workspaceId) => <AgentPage workspaceId={workspaceId} />,
  manage: (workspaceId) => <ManagePage workspaceId={workspaceId} />,
  machines: (workspaceId) => <MachinesPage workspaceId={workspaceId} />,
};

export function Shell() {
  const client = useClient();
  const page = useNavigation((navigation) => navigation.page);
  const picked = useNavigation((navigation) => navigation.workspaceId);
  const state = useWorkspaces();
  const workspace = state.status === "ready" ? pickWorkspace(state.data, picked) : undefined;
  const [assistantOpen, setAssistantOpen] = useState(false);
  const closeAssistant = useCallback(() => setAssistantOpen(false), []);
  useCallAudio();
  useEffect(() => desktop?.onOpenNotification((entry) => openNotification(client, entry as Notification)), [client]);
  return (
    <>
      <Scene />
      <div className={css.shell}>
        <TopBar
          workspaces={state.status === "ready" ? state.data : []}
          current={workspace}
          assistantOpen={assistantOpen}
          onAssistant={() => setAssistantOpen((open) => !open)}
        />
        <Rail />
        <main className={css.main}>
          {page === "gateway" ? (
            <GatewayPage />
          ) : workspace ? (
            PROJECT_PAGES[page](workspace.workspace_id)
          ) : (
            <Pane>
              <Empty>
                {state.status === "loading" ? (
                  "Đang mở dự án."
                ) : state.status === "error" ? (
                  <>
                    <p role="alert">Không đọc được danh sách dự án: {state.error.message}</p>
                    <Button onClick={state.retry}>Thử lại</Button>
                  </>
                ) : (
                  "Chưa có dự án nào. Bấm Chọn dự án ở thanh trên để mở một thư mục."
                )}
              </Empty>
            </Pane>
          )}
          {assistantOpen && <AssistantDrawer workspaceId={workspace?.workspace_id} onClose={closeAssistant} />}
        </main>
        <StatusBar />
      </div>
    </>
  );
}
