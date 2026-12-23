import type { FileChangeKind, Item, Todo } from "@/shared/api";

export interface Result {
  path: string;
  kind: FileChangeKind;
}

/** Files the conversation changed, newest first, each once. A file created here stays "new" when edited later. */
export function results(items: readonly Item[]): Result[] {
  const found = new Map<string, Result>();
  for (const { body } of items) {
    if (body.type !== "change") continue;
    for (const { path, old_path, kind } of body.files) {
      const before = found.get(old_path ?? path);
      found.delete(old_path ?? path);
      found.set(path, { path, kind: before?.kind === "created" && kind !== "deleted" ? "created" : kind });
    }
  }
  return [...found.values()].reverse();
}

/** The plan proposed last, as an item. */
export const latestPlan = (items: readonly Item[]) =>
  items.findLast((item): item is Item & { body: Extract<Item["body"], { type: "plan" }> } => item.body.type === "plan");

export interface PlanStep {
  text: string;
  state: "done" | "now" | "later";
}

/** Marks the first open step as the one in progress while the agent works. */
export function steps(todos: readonly Todo[], working: boolean): PlanStep[] {
  const now = working ? todos.findIndex((todo) => !todo.done) : -1;
  return todos.map(({ text, done }, index) => ({ text, state: done ? "done" : index === now ? "now" : "later" }));
}
