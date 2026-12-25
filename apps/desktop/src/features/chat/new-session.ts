import type { Execution, MethodTypes } from "@/shared/api";
import { AUTO } from "@/shared/lib/model";

/** What to ask for when the first message or call makes a conversation. */
export function newSession(workspaceId: string, orchestrates: boolean): MethodTypes["session.create"]["params"] {
  return {
    workspace_id: workspaceId,
    model_ref: AUTO,
    // Only this mode has the tools to plan and to hand work to workers. The host
    // refuses it in a virtual machine, which is where the settings put a
    // conversation by default; its workers still go where the plan says.
    ...(orchestrates ? { mode: "orchestrate", execution: "host" } : { mode: "normal" }),
  };
}

export const PLACES: Record<Execution, string> = { host: "Trên máy của bạn", vm: "Trong máy ảo" };
