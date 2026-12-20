import type { TodoItem } from "../../generated/protocol";
import { vi } from "../../i18n/vi";

export function TodoList({ items }: { items: TodoItem[] }) {
  if (items.length === 0) return null;
  const done = items.filter((item) => item.done).length;
  const percent = Math.round((done / items.length) * 100);
  return (
    <section className="todo-list" aria-label={vi.todo.title}>
      <header className="todo-header">
        <strong>{vi.todo.title}</strong>
        <span className="muted">{vi.todo.doneCount(done, items.length)}</span>
      </header>
      <div className="todo-progress" aria-hidden="true">
        <span style={{ width: `${percent}%` }} />
      </div>
      <ul>
        {items.map((item, index) => (
          <li key={`${index}-${item.text}`} className={item.done ? "is-done" : undefined}>
            <span className="todo-check" aria-hidden="true">
              {item.done ? "✓" : "○"}
            </span>
            <span>{item.text}</span>
            <span className="visually-hidden">
              {item.done ? vi.todo.itemDone : vi.todo.itemPending}
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}
