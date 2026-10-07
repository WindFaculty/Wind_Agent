import { cx } from "../../../shared/lib/cx";
import { EmptyState, Icon, type IconName } from "../../../shared/ui";
import type { TodoItem, TodoStatus } from "../../../shared/types/agent";

const STATUS_ICON: Record<TodoStatus, { icon: IconName; className: string }> = {
  completed: { icon: "check-circle", className: "text-ok" },
  in_progress: { icon: "arrow-right", className: "text-accent" },
  pending: { icon: "circle", className: "text-subtle" },
  cancelled: { icon: "close", className: "text-muted" },
};

/** Read-only by design: todos are agent-authored, the UI never writes them. */
export function TodoList({ todos }: { todos: TodoItem[] }) {
  if (todos.length === 0) {
    return <EmptyState icon="list" title="No todos" description="The agent has not published a plan for this session yet." />;
  }
  return (
    <ul className="flex flex-col gap-0.5">
      {todos.map((todo) => {
        const status = STATUS_ICON[todo.status];
        return (
          <li key={todo.id} className="flex items-start gap-2 rounded px-2 py-1.5 hover:bg-surface-2">
            <Icon name={status.icon} size={13} className={cx("mt-0.5 shrink-0", status.className)} />
            <span className={cx("min-w-0 flex-1 text-[12px] leading-relaxed", todo.status === "completed" ? "text-muted line-through" : "text-text")}>
              {todo.text}
            </span>
            <span className="shrink-0 font-mono text-[9.5px] uppercase tracking-wider text-subtle">{todo.status.replace("_", " ")}</span>
          </li>
        );
      })}
    </ul>
  );
}
