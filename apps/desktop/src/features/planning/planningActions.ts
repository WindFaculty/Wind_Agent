import type { PlanExecuteParams, SpecUpdateTaskParams } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError, type MethodTypes } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { useEditorStore } from "../../state/editorStore";
import { activeHost } from "../../state/runtime";
import { useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { openFile } from "../editor/editorActions";

export function planningError(error: unknown, fallback: string): string {
  const data = error instanceof RpcCallError ? error.data : undefined;
  switch (data?.code) {
    case "workspace_busy": return vi.planning.workspaceBusy;
    case "plan_not_executable": return vi.planning.notExecutable[data.reason];
    case "dependency_unmet": return vi.planning.dependencyUnmet(data.task_ids);
    case "file_locked": return vi.checkpoints.fileLocked(data.path);
    default: return fallback;
  }
}

export async function executePlan(
  host: Pick<HostClient, "call">,
  params: PlanExecuteParams,
  workspaceId: string,
  title?: string,
): Promise<string | undefined> {
  try {
    const result = await host.call("plan/execute", params);
    // The origin mode comes from ModeChanged. The new session is listed
    // without replacing the session that the user approved from.
    if (params.place === "new_session") {
      useWorkspaceStore.getState().upsertSession(workspaceId, {
        session_id: result.session_id,
        workspace_id: workspaceId,
        title,
        updated_ms: Date.now(),
      });
    }
    return undefined;
  } catch (error) {
    return planningError(error, vi.planning.executeFailed);
  }
}

export async function updateSpecTask(
  host: Pick<HostClient, "call">,
  params: SpecUpdateTaskParams,
): Promise<{ error: string } | MethodTypes["spec/update_task"]["result"]> {
  try {
    return await host.call("spec/update_task", params);
  } catch (error) {
    return { error: planningError(error, vi.planning.taskUpdateFailed) };
  }
}

export async function openPlanningFile(workspaceId: string, path: string): Promise<string | undefined> {
  try {
    await openFile(useEditorStore, activeHost(), workspaceId, path);
    useUiStore.getState().openFileTab(workspaceId, path);
    return undefined;
  } catch {
    return vi.planning.openFailed;
  }
}
