import type { ContentBlock, Item, ToolKind } from "@/shared/api";

export interface Step {
  id: string;
  verb: string;
  text: string;
  state: "running" | "waiting" | "done" | "failed";
  /** Full output, when there is one. */
  output?: string;
}

export type Entry =
  | { type: "user"; id: string; at: number | undefined; content: ContentBlock[] }
  | { type: "agent"; id: string; at: number | undefined; text: string }
  | { type: "plan"; id: string; at: number | undefined; title: string; text: string }
  | { type: "work"; id: string; at: number | undefined; steps: Step[]; summary: string };

const VERBS: Record<ToolKind, string> = {
  read: "Đọc",
  edit: "Sửa",
  exec: "Chạy",
  net: "Tải",
  agent: "Giao việc",
  search: "Tìm",
  browser: "Trình duyệt",
  other: "Dùng",
};

const STATES = {
  pending: "running",
  running: "running",
  waiting_approval: "waiting",
  completed: "done",
  failed: "failed",
  denied: "failed",
  cancelled: "failed",
} as const;

/** What workers tell the main agent. */
const NEWS = "Worker báo";

const CHANGES = { created: "Viết", modified: "Sửa", deleted: "Xóa", renamed: "Đổi tên" } as const;

/** Hosts write "Đọc a.ts" as the title; the verb already has its own column. */
const withoutVerb = (title: string, verb: string): string =>
  title.startsWith(`${verb} `) ? title.slice(verb.length + 1) : title;

/** What an item adds to a group of work, or nothing when it stands on its own. */
function stepsOf({ item_id: id, body, complete }: Item): Step[] | undefined {
  const done = (verb: string, text: string): Step[] => [{ id, verb, text, state: "done" }];
  switch (body.type) {
    case "reasoning":
      return complete ? [] : [{ id, verb: "Suy nghĩ", text: "", state: "running" }];
    case "tool_call": {
      // The plan panel shows these steps.
      if (body.tool === "todo_write") return [];
      const verb = VERBS[body.kind] ?? VERBS.other;
      return [
        {
          id,
          verb,
          text: withoutVerb(body.title, verb),
          state: STATES[body.status] ?? "done",
          ...(body.output !== undefined && { output: body.output }),
        },
      ];
    }
    case "change":
      return body.files.map((file) => ({
        id: `${id}:${file.path}`,
        verb: CHANGES[file.kind] ?? "Sửa",
        text: file.path,
        state: "done",
      }));
    case "subagent": {
      const state = { running: "running", completed: "done", failed: "failed", cancelled: "failed" } as const;
      return [{ id, verb: "Giao việc", text: body.task, state: state[body.state] ?? "done" }];
    }
    case "compaction":
      return done("Thu gọn", "Tóm tắt phần đầu hội thoại để đỡ tốn chỗ");
    // The host saves one after every turn; it is not work the agent did.
    case "checkpoint":
      return [];
    case "rewind":
      return done("Quay lại", "Khôi phục một mốc đã lưu");
    case "activity":
      return [{ id, verb: body.kind === "orchestration" ? NEWS : "Ghi nhận", text: body.title, state: body.ok ? "done" : "failed" }];
    case "user_message":
      // Written by the host for the agent, such as what workers report.
      return body.origin === "system" ? done("Nhận", "Tin báo của hệ thống") : undefined;
    case "assistant_message":
    case "plan":
      return undefined;
    default:
      // A type from a newer host.
      return done("Hoạt động", "Loại hoạt động mới, phiên bản này chưa hiện được");
  }
}

/** The step in progress, else the latest news of a worker, else a count per verb: "Đọc 2, chạy 1". */
export function summarize(steps: Step[]): string {
  const now = steps.findLast((step) => step.state === "running" || step.state === "waiting");
  if (now) return [now.verb, now.text].filter(Boolean).join(" ");
  const news = steps.findLast((step) => step.verb === NEWS);
  if (news) return news.text;
  const counts = new Map<string, number>();
  for (const { verb } of steps) counts.set(verb, (counts.get(verb) ?? 0) + 1);
  const text = [...counts].map(([verb, count]) => `${verb.toLowerCase()} ${count}`).join(", ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** Turns the history into what the conversation shows: messages, with the work between them folded. */
export function timeline(items: readonly Item[]): Entry[] {
  const entries: Entry[] = [];
  for (const item of items) {
    const { item_id: id, body, created_ms: at } = item;
    const steps = stepsOf(item);
    if (steps) {
      if (steps.length === 0) continue;
      const last = entries.at(-1);
      if (last?.type === "work") {
        // The tool that edited a file and the change it made are one step to the reader.
        const known = new Set(last.steps.map((step) => step.text));
        last.steps.push(...(body.type === "change" ? steps.filter((step) => !known.has(step.text)) : steps));
      }
      else entries.push({ type: "work", id, at, steps, summary: "" });
    } else if (body.type === "user_message") {
      entries.push({ type: "user", id, at, content: body.content });
    } else if (body.type === "assistant_message") {
      if (body.text) entries.push({ type: "agent", id, at, text: body.text });
    } else if (body.type === "plan") {
      entries.push({ type: "plan", id, at, title: body.title ?? "Kế hoạch", text: body.text });
    }
  }
  for (const entry of entries) if (entry.type === "work") entry.summary = summarize(entry.steps);
  return entries;
}
