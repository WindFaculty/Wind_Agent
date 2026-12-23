/** Thành phần liên thông mạnh (Tarjan); chỉ trả nhóm có từ hai đỉnh. */
export function cycles(graph: Map<string, Set<string>>): string[][] {
  const index = new Map<string, number>();
  const low = new Map<string, number>();
  const stack: string[] = [];
  const active = new Set<string>();
  const groups: string[][] = [];
  const visit = (node: string) => {
    index.set(node, index.size);
    low.set(node, index.get(node) ?? 0);
    stack.push(node);
    active.add(node);
    for (const next of graph.get(node) ?? []) {
      if (!index.has(next)) {
        visit(next);
        low.set(node, Math.min(low.get(node) ?? 0, low.get(next) ?? 0));
      } else if (active.has(next)) low.set(node, Math.min(low.get(node) ?? 0, index.get(next) ?? 0));
    }
    if (low.get(node) !== index.get(node)) return;
    const group: string[] = [];
    for (;;) {
      const top = stack.pop();
      if (top === undefined) break;
      active.delete(top);
      group.push(top);
      if (top === node) break;
    }
    if (group.length > 1) groups.push(group.sort());
  };
  for (const node of [...graph.keys()].sort()) if (!index.has(node)) visit(node);
  return groups;
}

/** Đường ngắn nhất `from → … → to`, dùng để chỉ ra vòng cho người đọc. */
export function shortestPath(graph: Map<string, Set<string>>, from: string, to: string): string[] {
  const previous = new Map<string, string>([[from, from]]);
  const queue = [from];
  for (let node = queue.shift(); node !== undefined; node = queue.shift()) {
    if (node === to) {
      const path = [to];
      while (path[0] !== from) path.unshift(previous.get(path[0] ?? from) ?? from);
      return path;
    }
    for (const next of graph.get(node) ?? []) {
      if (previous.has(next)) continue;
      previous.set(next, node);
      queue.push(next);
    }
  }
  return [];
}

/** Mọi đỉnh tới được `starts` khi đi ngược cạnh, gồm cả chính nó. */
export function dependents(graph: Map<string, Set<string>>, starts: Iterable<string>): Set<string> {
  const found = new Set(starts);
  for (let grew = true; grew; ) {
    grew = false;
    for (const [node, targets] of graph) {
      if (found.has(node) || ![...targets].some((target) => found.has(target))) continue;
      found.add(node);
      grew = true;
    }
  }
  return found;
}
