import type { OrchTask } from "../../generated/protocol";

export const DAG_NODE_WIDTH = 220;
export const DAG_NODE_HEIGHT = 96;
export const DAG_GAP_X = 56;
export const DAG_GAP_Y = 20;

export interface DagNode {
  task: OrchTask;
  layer: number;
  row: number;
  x: number;
  y: number;
}

export interface DagEdge {
  from: string;
  to: string;
}

export interface DagLayout {
  nodes: DagNode[];
  edges: DagEdge[];
  layers: OrchTask[][];
  width: number;
  height: number;
}

export function sortTasks(tasks: OrchTask[]): OrchTask[] {
  return [...tasks].sort(
    (left, right) =>
      left.created_ms - right.created_ms ||
      (left.id < right.id ? -1 : left.id > right.id ? 1 : 0),
  );
}

/**
 * Deterministic layered layout for a Run's task DAG (no external library):
 * layer = longest dependency chain, nodes in each layer ordered by the mean
 * row of their dependencies (barycenter) then creation order.
 */
export function layoutDag(input: OrchTask[]): DagLayout {
  const tasks = sortTasks(input);
  const byId = new Map(tasks.map((task) => [task.id, task]));
  const layerOf = new Map<string, number>();
  const visiting = new Set<string>();

  function layerOfTask(task: OrchTask): number {
    const cached = layerOf.get(task.id);
    if (cached !== undefined) return cached;
    if (visiting.has(task.id)) return 0; // cycle guard; host rejects cyclic DAGs
    visiting.add(task.id);
    let value = 0;
    for (const dep of task.deps) {
      const parent = byId.get(dep);
      if (parent) value = Math.max(value, layerOfTask(parent) + 1);
    }
    visiting.delete(task.id);
    layerOf.set(task.id, value);
    return value;
  }

  const maxLayer = tasks.reduce((max, task) => Math.max(max, layerOfTask(task)), 0);
  const layers: OrchTask[][] = Array.from({ length: tasks.length === 0 ? 0 : maxLayer + 1 }, () => []);
  for (const task of tasks) layers[layerOfTask(task)]!.push(task);

  const rowOf = new Map<string, number>();
  for (const current of layers) {
    const center = (task: OrchTask) => {
      const rows = task.deps
        .map((dep) => rowOf.get(dep))
        .filter((row): row is number => row !== undefined);
      return rows.length === 0
        ? Number.MAX_SAFE_INTEGER
        : rows.reduce((sum, row) => sum + row, 0) / rows.length;
    };
    const ordered = [...current].sort(
      (left, right) =>
        center(left) - center(right) ||
        left.created_ms - right.created_ms ||
        (left.id < right.id ? -1 : left.id > right.id ? 1 : 0),
    );
    current.splice(0, current.length, ...ordered);
    current.forEach((task, row) => rowOf.set(task.id, row));
  }

  const nodes: DagNode[] = [];
  layers.forEach((layerTasks, layerIndex) => {
    layerTasks.forEach((task, row) => {
      nodes.push({
        task,
        layer: layerIndex,
        row,
        x: layerIndex * (DAG_NODE_WIDTH + DAG_GAP_X),
        y: row * (DAG_NODE_HEIGHT + DAG_GAP_Y),
      });
    });
  });

  const edges: DagEdge[] = [];
  for (const task of tasks) {
    for (const dep of task.deps) {
      if (byId.has(dep)) edges.push({ from: dep, to: task.id });
    }
  }

  const rows = layers.reduce((max, layerTasks) => Math.max(max, layerTasks.length), 0);
  const width = layers.length === 0
    ? 0
    : layers.length * DAG_NODE_WIDTH + (layers.length - 1) * DAG_GAP_X;
  const height = rows === 0 ? 0 : rows * DAG_NODE_HEIGHT + (rows - 1) * DAG_GAP_Y;
  return { nodes, edges, layers, width, height };
}
