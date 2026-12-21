import { type KeyboardEvent, useId, useMemo } from "react";
import type { OrchTask } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { cardStatusLabel, cardStatusTone, parseCardStatus } from "./cardStatus";
import {
  DAG_NODE_HEIGHT,
  DAG_NODE_WIDTH,
  layoutDag,
} from "./dagLayout";
import { taskStateLabel, taskTone } from "./labels";

export function moveDagFocus(event: KeyboardEvent<HTMLElement>): void {
  const step =
    event.key === "ArrowRight" || event.key === "ArrowDown"
      ? 1
      : event.key === "ArrowLeft" || event.key === "ArrowUp"
        ? -1
        : 0;
  if (!step) return;
  const nodes = Array.from(
    event.currentTarget.querySelectorAll<HTMLElement>("[data-orch-node]"),
  );
  const index = nodes.findIndex((node) => node === event.target);
  if (index < 0) return;
  event.preventDefault();
  nodes[(index + step + nodes.length) % nodes.length]?.focus();
}

export function TaskGraph({
  tasks,
  selectedTaskId,
  onSelect,
}: {
  tasks: OrchTask[];
  selectedTaskId?: string;
  onSelect: (taskId: string) => void;
}) {
  const layout = useMemo(() => layoutDag(tasks), [tasks]);
  const rawId = useId();
  const markerId = `orch-arrow-${rawId.replace(/[^a-zA-Z0-9_-]/g, "")}`;
  const nodeById = useMemo(
    () => new Map(layout.nodes.map((node) => [node.task.id, node])),
    [layout],
  );
  const taskById = useMemo(
    () => new Map(tasks.map((task) => [task.id, task])),
    [tasks],
  );
  const summary = vi.orchestration.graphSummary(
    layout.layers.map((layer) => layer.map((task) => task.title).join(", ")),
  );
  if (layout.nodes.length === 0) {
    return <p className="muted">{vi.orchestration.emptyTasks}</p>;
  }
  return (
    <div className="orch-dag-scroll" onKeyDown={moveDagFocus}>
      <p className="visually-hidden" data-testid="orch-dag-summary">
        {summary}
      </p>
      <div
        className="orch-dag"
        data-testid="orch-dag"
        style={{ width: layout.width, height: layout.height }}
      >
        <svg
          className="orch-dag-edges"
          aria-hidden="true"
          focusable="false"
          width={layout.width}
          height={layout.height}
          viewBox={`0 0 ${layout.width} ${layout.height}`}
        >
          <defs>
            <marker
              id={markerId}
              viewBox="0 0 10 10"
              refX="9"
              refY="5"
              markerWidth="6"
              markerHeight="6"
              orient="auto-start-reverse"
            >
              <path d="M 0 0 L 10 5 L 0 10 z" fill="currentColor" />
            </marker>
          </defs>
          {layout.edges.map((edge) => {
            const from = nodeById.get(edge.from);
            const to = nodeById.get(edge.to);
            if (!from || !to) return null;
            const x1 = from.x + DAG_NODE_WIDTH;
            const y1 = from.y + DAG_NODE_HEIGHT / 2;
            const x2 = to.x;
            const y2 = to.y + DAG_NODE_HEIGHT / 2;
            const dx = Math.max(24, (x2 - x1) / 2);
            const source = taskById.get(edge.from);
            const tone = source ? taskTone(source.state) : "muted";
            return (
              <path
                key={`${edge.from}->${edge.to}`}
                className={`orch-edge orch-edge-${tone}`}
                data-edge={`${edge.from}->${edge.to}`}
                d={`M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`}
                markerEnd={`url(#${markerId})`}
              />
            );
          })}
        </svg>
        {layout.nodes.map((node) => {
          const task = node.task;
          const tone = taskTone(task.state);
          const card = parseCardStatus(task.note);
          const selected = task.id === selectedTaskId;
          const label = vi.orchestration.taskLabel(
            task.title,
            taskStateLabel(task.state),
            task.attempt,
            task.deps.length,
          );
          return (
            <button
              key={task.id}
              type="button"
              className={`orch-node orch-tone-${tone}${selected ? " selected" : ""}`}
              data-orch-node
              data-task-id={task.id}
              aria-pressed={selected}
              aria-label={label}
              title={task.title}
              style={{
                left: node.x,
                top: node.y,
                width: DAG_NODE_WIDTH,
                height: DAG_NODE_HEIGHT,
              }}
              onClick={() => onSelect(task.id)}
            >
              <strong className="orch-node-title">{task.title}</strong>
              <span className="orch-node-meta">
                <span className={`orch-badge orch-badge-${tone}`}>{taskStateLabel(task.state)}</span>
                {card.status ? (
                  <span
                    className={`orch-badge orch-badge-${cardStatusTone(card.status)} orch-card-status`}
                  >
                    {cardStatusLabel(card.status)}
                  </span>
                ) : null}
                {task.attempt > 0 ? (
                  <span className="orch-meta">{vi.orchestration.attempt(task.attempt)}</span>
                ) : null}
              </span>
              {card.text ? <span className="orch-note">{card.text}</span> : null}
            </button>
          );
        })}
      </div>
    </div>
  );
}
