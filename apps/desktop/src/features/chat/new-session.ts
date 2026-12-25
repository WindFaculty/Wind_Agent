import type { Execution, MethodTypes, Setting } from "@/shared/api";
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

/** Shown while the host makes a conversation; it answers once the machine is on. */
export const openingNote = ({ orchestration, agent }: Setting): string =>
  !orchestration.enabled && agent.default_execution === "vm"
    ? "Đang mở hội thoại trong máy ảo. Nếu máy đang tắt thì phải chờ khởi động, lần đầu lâu hơn."
    : "Đang mở hội thoại…";

export const PLACES: Record<Execution, string> = { host: "Trên máy của bạn", vm: "Trong máy ảo" };
