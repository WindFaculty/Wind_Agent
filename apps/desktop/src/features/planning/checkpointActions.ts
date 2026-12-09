import type { CheckpointRestoreParams, RewindScope } from "../../generated/protocol";
import type { HostClient } from "../../ipc/host";

export async function confirmCheckpointRestore(
  host: Pick<HostClient, "call">,
  pending: { current: boolean },
  workspaceId: string,
  sessionId: string,
  checkpointId: string,
  scope: RewindScope,
  files: string[],
) {
  if (pending.current) return;
  pending.current = true;
  try {
    const params: CheckpointRestoreParams = {
      workspace_id: workspaceId,
      session_id: sessionId,
      checkpoint_id: checkpointId,
      scope,
    };
    if (scope === "files" && files.length) params.files = files;
    return await host.call("checkpoint/restore", params);
  } finally {
    pending.current = false;
  }
}
