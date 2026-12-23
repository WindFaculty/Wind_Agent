import { defineLive, useLive, type Workspace, type WorkspacesEvent } from "@/shared/api";

export function applyWorkspacesEvent(list: Workspace[], event: WorkspacesEvent): Workspace[] {
  if (event.type !== "workspace.created" && event.type !== "workspace.updated") return list;
  const at = list.findIndex((workspace) => workspace.workspace_id === event.data.workspace_id);
  return at < 0 ? [...list, event.data] : list.with(at, event.data);
}

const workspacesLive = defineLive<null, Workspace[], "workspaces">({
  key: () => "",
  topic: () => "workspaces",
  load: async (client) => {
    const { items, watermark } = await client.workspace.list();
    return { data: items, watermark };
  },
  apply: applyWorkspacesEvent,
});

export const useWorkspaces = () => useLive(workspacesLive, null);

/** The picked project, else the first open one, else any. */
export const pickWorkspace = (list: readonly Workspace[], id: string | undefined): Workspace | undefined =>
  list.find((workspace) => workspace.workspace_id === id) ?? list.find((workspace) => workspace.is_open) ?? list[0];
