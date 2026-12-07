import type { PermissionDecision, PermissionRespondParams } from "../../generated/protocol";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import type { PermissionRequested } from "../../state/sessionStore";

/** Builds the response verbatim; the approval token is opaque to the UI. */
export function permissionParams(
  request: PermissionRequested,
  decision: PermissionDecision,
): PermissionRespondParams {
  return {
    request_id: request.request_id,
    approval_token: request.approval_token,
    decision,
  };
}

export type PermissionErrorKind = "invalid" | "expired" | "other";

export function permissionErrorKind(error: unknown): PermissionErrorKind {
  if (error instanceof RpcCallError) {
    if (error.data?.code === "approval_invalid") return "invalid";
    if (error.data?.code === "approval_expired") return "expired";
  }
  return "other";
}

export async function answerPermission(
  host: HostClient,
  request: PermissionRequested,
  decision: PermissionDecision,
): Promise<void> {
  await host.call("permission/respond", permissionParams(request, decision));
}
