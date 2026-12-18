import type { VmSessionSummary, VmState } from "../../generated/protocol";
import type { CreateSessionVmOptions } from "../../state/runtime";
import type { SessionRecord } from "../../state/sessionStore";
import { excerpt, type SessionStatus } from "../workspace/sessionGroups";
import type { VmSessionChoice } from "./VmSessionFields";
import { lastLines } from "./vmScreenCore";
import { vmText } from "./vmText";

/** Việc agent trong máy ảo đang làm, rút từ bản ghi phiên ở frontend. */
export type AgentActivityKind =
  | "unknown"
  | "idle"
  | "thinking"
  | "writing"
  | "tool"
  | "waiting"
  | "done"
  | "failed"
  | "interrupted";

export interface AgentActivity {
  kind: AgentActivityKind;
  label: string;
  /** Chi tiết ngắn: công cụ đang chạy, câu trả lời cuối, lỗi… */
  detail?: string;
  /** Hai dòng cuối output trực tiếp của công cụ đang chạy (chỉ kind "tool"). */
  output?: string;
  todo?: { done: number; total: number };
}

const RUNNING_TOOL = new Set(["pending", "running"]);

/** Bỏ ký hiệu markdown để một dòng tóm tắt đọc như văn bản thường. */
export function plainExcerpt(text: string, max = 90): string {
  const plain = text
    .replace(/```[\s\S]*?(```|$)/g, " ")
    .replace(/`([^`]*)`/g, "$1")
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/^\s{0,3}(#{1,6}|>|[-*+]|\d+[.)])\s+/gm, "")
    .replace(/(\*\*|\*|~~)(\S(?:.*?\S)?)\1/g, "$2");
  return excerpt(plain, max);
}

function lastAssistantText(record: SessionRecord): string | undefined {
  for (let t = record.turns.length - 1; t >= 0; t -= 1) {
    const turn = record.turns[t];
    if (!turn) continue;
    for (let i = turn.itemIds.length - 1; i >= 0; i -= 1) {
      const item = record.items[turn.itemIds[i] ?? ""];
      if (item?.kind === "assistant" && item.text.trim()) return plainExcerpt(item.text);
    }
  }
  return undefined;
}

function liveStep(record: SessionRecord, turnId: string): Omit<AgentActivity, "todo"> {
  const turn = record.turns.find((entry) => entry.turnId === turnId);
  const ids = turn?.itemIds ?? [];
  for (let i = ids.length - 1; i >= 0; i -= 1) {
    const item = record.items[ids[i] ?? ""];
    if (!item) continue;
    if (item.kind === "tool" && item.tool && RUNNING_TOOL.has(item.tool.status)) {
      const name = item.tool.title.trim() || item.tool.tool;
      const output = lastLines(item.tool.outputPreview, 2);
      return {
        kind: "tool",
        label: vmText.agentTool,
        detail: excerpt(name, 90),
        ...(output === undefined ? {} : { output }),
      };
    }
    if (item.kind === "subagent" && item.subagent && item.subagent.status === "running") {
      return { kind: "tool", label: vmText.agentSubagent, detail: excerpt(item.subagent.task, 90) };
    }
    if (item.kind === "assistant" && !item.complete && item.text.trim()) {
      return { kind: "writing", label: vmText.agentWriting, detail: plainExcerpt(item.text) };
    }
    if (item.kind === "tool" || item.kind === "assistant") break;
  }
  return { kind: "thinking", label: vmText.agentThinking };
}

/** Mô tả hoạt động hiện tại của một agent (phiên) để hiện trong khung "Máy ảo". */
export function describeAgentActivity(record: SessionRecord | undefined): AgentActivity {
  if (!record || (!record.loaded && record.turns.length === 0)) {
    return { kind: "unknown", label: vmText.agentUnknown };
  }
  const todo = record.todo.length > 0
    ? { done: record.todo.filter((entry) => entry.done).length, total: record.todo.length }
    : undefined;
  const withTodo = (activity: Omit<AgentActivity, "todo">): AgentActivity =>
    todo ? { ...activity, todo } : activity;
  const permissions = Object.values(record.permissions);
  if (permissions.length > 0) {
    return withTodo({
      kind: "waiting",
      label: vmText.agentWaiting,
      detail: excerpt(permissions[0]?.request.summary ?? "", 90) || undefined,
    });
  }
  if (record.currentTurnId !== undefined) return withTodo(liveStep(record, record.currentTurnId));
  const last = record.turns.at(-1);
  if (!last) return { kind: "idle", label: vmText.agentIdle };
  if (last.state === "failed" || last.state === "failed_cleanup") {
    return withTodo({ kind: "failed", label: vmText.agentFailed, detail: last.error });
  }
  if (last.state === "interrupted" || last.state === "cancelled") {
    return withTodo({ kind: "interrupted", label: vmText.agentInterrupted });
  }
  return withTodo({ kind: "done", label: vmText.agentDone, detail: lastAssistantText(record) });
}

/** Agent đang bận (để sắp lên đầu và hiện nút dừng). */
export function isAgentBusy(activity: AgentActivity): boolean {
  return activity.kind === "thinking" || activity.kind === "writing"
    || activity.kind === "tool" || activity.kind === "waiting";
}

/** Agent bận lên trước, rồi theo thứ tự mới cập nhật của host. */
export function orderVmAgents(
  sessions: VmSessionSummary[],
  records: Record<string, SessionRecord>,
): VmSessionSummary[] {
  return sessions
    .map((session, index) => ({
      session,
      index,
      busy: isAgentBusy(describeAgentActivity(records[session.session_id])),
    }))
    .sort((a, b) => Number(b.busy) - Number(a.busy) || a.index - b.index)
    .map((entry) => entry.session);
}

const VM_STATE_LABEL: Record<VmState, string> = {
  creating: vmText.creating,
  running: vmText.running,
  stopped: vmText.stopped,
  attaching: vmText.attaching,
  error: vmText.error,
  not_created: vmText.not_created,
};

export function vmStateLabel(state: VmState): string {
  return VM_STATE_LABEL[state] ?? state;
}

/** Chấm trạng thái dùng chung kiểu với danh sách Phiên. */
export function agentDot(activity: AgentActivity): SessionStatus {
  switch (activity.kind) {
    case "thinking":
    case "writing":
    case "tool":
      return "running";
    case "waiting":
      return "waiting";
    case "failed":
      return "failed";
    case "interrupted":
      return "interrupted";
    default:
      return "done";
  }
}

/** Tùy chọn `session/new` cho một agent chạy trong máy ảo. */
export function vmCreateOptions(choice: VmSessionChoice): CreateSessionVmOptions {
  return {
    preset: choice.preset,
    root_workload: choice.rootWorkload,
    processors: choice.processors,
    ram_mib: choice.ramMib,
    ...(choice.ramMaxMib > 0 ? { ram_max_mib: choice.ramMaxMib } : {}),
    scratch_gib: choice.scratchGib,
    ...(choice.gui ? { gui: true } : {}),
  };
}
