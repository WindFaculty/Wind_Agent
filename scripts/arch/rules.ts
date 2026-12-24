import { cycles, shortestPath } from "./graph";

export interface Crate {
  name: string;
  /** Đường dẫn thư mục tính từ gốc repo, dùng `/`. */
  path: string;
  /** Phụ thuộc trong workspace, gồm cả dev. */
  internal: string[];
  /** Phần của `internal` chỉ mã test dùng. */
  dev?: string[];
  /** Phụ thuộc thường và build từ crates.io; không gồm dev. */
  external: string[];
}

export interface Layer {
  name: string;
  paths: string[];
  allow: string[];
  /** Được thêm cho mã test, để kiểm cùng lõi thật của mảng khác. */
  allow_dev?: string[];
  forbid_external?: string[];
}

export interface Config {
  layer: Layer[];
  /**
   * Crate chưa chuyển sang cây mới: danh sách phụ thuộc bị đóng băng. Tầng nền
   * và các crate `api` thì dùng tự do, không cần liệt kê.
   */
  legacy: Record<string, string[]>;
  exception?: { from: string; to: string; reason: string }[];
}

export type ModuleGraph = Map<string, Set<string>>;
/** Crate → các cạnh `a -> b` nằm trong vòng. */
export type Baseline = Record<string, string[]>;

const escape = (text: string) => text.replace(/[.+^$()|[\]\\]/g, "\\$&");

/** `{x}` bắt một đoạn, `*` khớp một đoạn. Trả các đoạn bắt được, hoặc null. */
export function matchPath(pattern: string, path: string): Record<string, string> | null {
  const source = pattern
    .split("/")
    .map((part) => (part === "*" ? "[^/]+" : /^\{\w+\}$/.test(part) ? `(?<${part.slice(1, -1)}>[^/]+)` : escape(part)))
    .join("/");
  const match = new RegExp(`^${source}$`).exec(path);
  return match ? { ...match.groups } : null;
}

const fill = (pattern: string, values: Record<string, string>) =>
  pattern.replace(/\{(\w+)\}/g, (whole, key: string) => values[key] ?? whole);

export function checkDependencies(crates: Crate[], config: Config): string[] {
  const errors: string[] = [];
  const byName = new Map(crates.map((crate) => [crate.name, crate]));
  const open = config.layer.filter((layer) => ["foundation", "domain-api", "service-api"].includes(layer.name));
  const shared = (name: string) => {
    const path = byName.get(name)?.path;
    return path !== undefined && open.some((layer) => layer.paths.some((pattern) => matchPath(pattern, path)));
  };
  const usedExceptions = new Set<string>();
  const excepted = (from: string, to: string) => {
    if (!config.exception?.some((e) => e.from === from && e.to === to && e.reason.trim())) return false;
    usedExceptions.add(`${from} -> ${to}`);
    return true;
  };

  for (const crate of crates) {
    const dependencies = [...new Set(crate.internal)].filter((name) => name !== crate.name).sort();
    const testOnly = new Set(crate.dev);
    const frozen = config.legacy[crate.name];
    if (frozen) {
      const product = dependencies.filter((name) => !testOnly.has(name));
      for (const name of product)
        if (!frozen.includes(name) && !shared(name) && !excepted(crate.name, name))
          errors.push(`${crate.name} -> ${name}: phụ thuộc mới của crate cũ. Danh sách ở [legacy] chỉ được ngắn đi.`);
      for (const name of frozen)
        if (!product.includes(name))
          errors.push(`${crate.name} -> ${name}: không còn dùng, hãy xóa khỏi [legacy] trong arch.toml.`);
      continue;
    }

    let layer: Layer | undefined;
    let values: Record<string, string> = {};
    for (const candidate of config.layer) {
      const match = candidate.paths.map((path) => matchPath(path, crate.path)).find((found) => found !== null);
      if (!match) continue;
      layer = candidate;
      values = match;
      break;
    }
    if (!layer) {
      errors.push(`${crate.name} (${crate.path}): không thuộc tầng nào trong arch.toml.`);
      continue;
    }
    for (const name of dependencies) {
      const target = byName.get(name);
      const ok =
        target !== undefined &&
        config.legacy[name] === undefined &&
        [...layer.allow, ...(testOnly.has(name) ? (layer.allow_dev ?? []) : [])].some((pattern) => matchPath(fill(pattern, values), target.path) !== null);
      if (!ok && !excepted(crate.name, name))
        errors.push(`${crate.name} -> ${name}: tầng "${layer.name}" không được phụ thuộc ${target?.path ?? name}.`);
    }
    for (const name of crate.external)
      if (layer.forbid_external?.includes(name))
        errors.push(`${crate.name} -> ${name}: tầng "${layer.name}" không được dùng thư viện này.`);
  }

  for (const name of Object.keys(config.legacy))
    if (!byName.has(name)) errors.push(`${name}: crate không còn, hãy xóa khỏi [legacy] trong arch.toml.`);
  for (const e of config.exception ?? [])
    if (!usedExceptions.has(`${e.from} -> ${e.to}`))
      errors.push(`${e.from} -> ${e.to}: ngoại lệ thừa hoặc thiếu lý do, hãy xóa hoặc bổ sung.`);
  return errors;
}

/** Các cạnh nối hai module trong cùng một vòng. */
export function cyclicEdges(graph: ModuleGraph): string[] {
  const edges: string[] = [];
  for (const group of cycles(graph))
    for (const from of group)
      for (const to of graph.get(from) ?? []) if (group.includes(to)) edges.push(`${from} -> ${to}`);
  return edges.sort();
}

export function checkCycles(
  graphs: Map<string, ModuleGraph>,
  baseline: Baseline,
  locate: (crate: string, edge: string) => string = () => "",
): string[] {
  const errors: string[] = [];
  for (const [crate, graph] of graphs) {
    const known = new Set(baseline[crate] ?? []);
    const current = cyclicEdges(graph);
    for (const edge of current) {
      if (known.has(edge)) continue;
      const [from = "", to = ""] = edge.split(" -> ");
      const back = shortestPath(graph, to, from).join(" -> ");
      errors.push(`${crate}: vòng module mới ${from} -> ${back}${locate(crate, edge)}`);
    }
    for (const edge of known)
      if (!current.includes(edge)) errors.push(`${crate}: ${edge} đã hết vòng, chạy "bun run arch:update" để ghi nhận.`);
  }
  for (const crate of Object.keys(baseline))
    if (!graphs.has(crate)) errors.push(`${crate}: crate không còn, chạy "bun run arch:update".`);
  return errors;
}

/** Mốc mới chỉ gồm các cạnh cũ còn tồn tại; không bao giờ thêm cạnh. */
export function shrinkBaseline(graphs: Map<string, ModuleGraph>, baseline: Baseline): Baseline {
  const next: Baseline = {};
  for (const crate of Object.keys(baseline).sort()) {
    const graph = graphs.get(crate);
    const kept = graph ? cyclicEdges(graph).filter((edge) => baseline[crate]?.includes(edge)) : [];
    if (kept.length > 0) next[crate] = kept;
  }
  return next;
}
