import type { ReactNode } from "react";
import { AgentPage } from "@/pages/agent";
import { MachinesPage } from "@/pages/machines";
import { FilesPage } from "@/pages/files";
import { ManagePage } from "@/pages/manage";
import { UpcomingPage } from "@/pages/upcoming";
import { pickWorkspace, useWorkspaces } from "@/entities/workspace";
import { useNavigation, type PageId } from "@/shared/navigation";
import { Button } from "@/shared/ui/Button";
import { Empty, Pane } from "@/shared/ui/Pane";
import { Rail } from "./Rail";
import { Scene } from "./Scene";
import css from "./Shell.module.css";
import { StatusBar } from "./StatusBar";
import { TopBar } from "./TopBar";

const PAGES: Record<PageId, (workspaceId: string) => ReactNode> = {
  files: (workspaceId) => <FilesPage key={workspaceId} workspaceId={workspaceId} />,
  agent: (workspaceId) => <AgentPage workspaceId={workspaceId} />,
  manage: (workspaceId) => <ManagePage workspaceId={workspaceId} />,
  machines: (workspaceId) => <MachinesPage workspaceId={workspaceId} />,
  gateway: () => <UpcomingPage name="Gateway" />,
};

export function Shell() {
  const page = useNavigation((navigation) => navigation.page);
  const picked = useNavigation((navigation) => navigation.workspaceId);
  const state = useWorkspaces();
  const workspace = state.status === "ready" ? pickWorkspace(state.data, picked) : undefined;
  return (
    <>
      <Scene />
      <div className={css.shell}>
        <TopBar workspaces={state.status === "ready" ? state.data : []} current={workspace} />
        <Rail />
        <main className={css.main}>
          {workspace ? (
            PAGES[page](workspace.workspace_id)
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
        </main>
        <StatusBar />
      </div>
    </>
  );
}
