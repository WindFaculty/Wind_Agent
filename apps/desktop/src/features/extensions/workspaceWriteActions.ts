import type { WorkspaceRevokeWriteResult, WriteGrant } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";

export function writeGrantErrorMessage(error: unknown): string {
  if (error instanceof RpcCallError && error.message.trim().length > 0) {
    return error.message;
  }
  return vi.workspaceWrite.actionFailed;
}

export async function fetchWorkspaceWriteGrant(
  host: Pick<HostClient, "call">,
  workspaceId: string,
): Promise<WriteGrant | undefined> {
  const result = await host.call("workspace/list", {});
  return result.workspaces.find((entry) => entry.workspace_id === workspaceId)?.write_grant;
}

export async function revokeWorkspaceWrite(
  host: Pick<HostClient, "call">,
  workspaceId: string,
  pending?: { current: boolean },
): Promise<WorkspaceRevokeWriteResult | undefined> {
  if (pending?.current) return undefined;
  if (pending) pending.current = true;
  try {
    return await host.call("workspace/revoke_write", { workspace_id: workspaceId });
  } finally {
    if (pending) pending.current = false;
  }
}

export async function grantWorkspaceWrite(
  host: Pick<HostClient, "call">,
  workspaceId: string,
): Promise<void> {
  await host.call("workspace/grant_write", { workspace_id: workspaceId });
}
