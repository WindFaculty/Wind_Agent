import type { ReactNode } from "react";
import { AgentPage } from "@/pages/agent";
import { MachinesPage } from "@/pages/machines";
import { ManagePage } from "@/pages/manage";
import { UpcomingPage } from "@/pages/upcoming";
import { useNavigation, type PageId } from "@/shared/navigation";
import { Rail } from "./Rail";
import { Scene } from "./Scene";
import css from "./Shell.module.css";
import { StatusBar } from "./StatusBar";
import { TopBar } from "./TopBar";

const PAGES: Record<PageId, (workspaceId: string) => ReactNode> = {
  files: () => <UpcomingPage name="Thư mục" />,
  agent: (workspaceId) => <AgentPage workspaceId={workspaceId} />,
  manage: (workspaceId) => <ManagePage workspaceId={workspaceId} />,
  machines: (workspaceId) => <MachinesPage workspaceId={workspaceId} />,
  gateway: () => <UpcomingPage name="Gateway" />,
};

export function Shell({ workspaceId }: { workspaceId: string }) {
  const page = useNavigation((navigation) => navigation.page);
  return (
    <>
      <Scene />
      <div className={css.shell}>
        <TopBar />
        <Rail />
        <main className={css.main}>{PAGES[page](workspaceId)}</main>
        <StatusBar />
      </div>
    </>
  );
}
