/** Deterministic code graph with the shape of this repository (~900 files, ~5,000 links). */
import type {
  GraphBoundary,
  GraphEdge,
  GraphEdgeKind,
  GraphFile,
  GraphFileLink,
  GraphFlowStep,
  GraphImpactItem,
  GraphLanguage,
  GraphNodeRef,
  GraphSemanticState,
  GraphSymbol,
  GraphTraceSpan,
  GraphTraceSummary,
  WorkspaceUpdate,
} from "../../generated/protocol";
import type { Method, MethodTypes } from "../client";

type CodegraphMethod = Extract<Method, `codegraph/${string}`>;
export type CodegraphHandlers = {
  [M in CodegraphMethod]: (params: MethodTypes[M]["params"]) => MethodTypes[M]["result"];
};

export interface MockGraph {
  files: GraphFile[];
  links: GraphFileLink[];
}

const AREAS: [dir: string, count: number, language: GraphLanguage, boundary: GraphBoundary][] = [
  ...["agent", "gateway", "runtime-host", "codegraph", "workspace", "tools", "store", "vm", "lsp", "protocol", "company", "browser"].map(
    (name, index): [string, number, GraphLanguage, GraphBoundary] => [
      `crates/${name}/src`,
      36 + ((index * 7) % 30),
      "rust",
      name === "protocol" ? "shared" : "backend",
    ],
  ),
  ...["chat", "editor", "review", "codegraph", "settings", "models", "orchestration", "workspace"].map(
    (name): [string, number, GraphLanguage, GraphBoundary] => [`apps/desktop/src/features/${name}`, 22, "tsx", "ui"],
  ),
  ["apps/desktop/src/app", 14, "tsx", "ui"],
  ["apps/desktop/src/state", 26, "typescript", "ui"],
  ["apps/desktop/src/ipc", 12, "typescript", "ipc"],
  ["apps/desktop/src-tauri/src", 14, "rust", "ipc"],
  ["scripts", 10, "typescript", "tooling"],
  ["tools/winddoc/src", 30, "typescript", "tooling"],
  ["tests", 24, "typescript", "test"],
  ["crates/agent/tests", 24, "rust", "test"],
];

const EXTENSION: Record<GraphLanguage, string> = {
  rust: "rs",
  typescript: "ts",
  tsx: "tsx",
  javascript: "js",
  python: "py",
};

function random(seed: number): () => number {
  let value = seed >>> 0 || 1;
  return () => {
    value ^= value << 13;
    value ^= value >>> 17;
    value ^= value << 5;
    return (value >>> 0) / 4294967296;
  };
}

export function buildMockGraph(seed = 7, linkTarget = 5000): MockGraph {
  const next = random(seed);
  const files: GraphFile[] = [];
  const ranges: { start: number; end: number; boundary: GraphBoundary }[] = [];
  for (const [dir, count, language, boundary] of AREAS) {
    const start = files.length;
    for (let index = 0; index < count; index += 1) {
      const sub = count > 30 && index % 3 === 0 ? "inner/" : "";
      files.push({
        path: `${dir}/${sub}module_${String(index).padStart(2, "0")}.${EXTENSION[language]}`,
        language,
        boundary,
        lines: 40 + Math.floor(next() * 800),
        symbols: 2 + Math.floor(next() * 7),
        partial: index === 5,
      });
    }
    ranges.push({ start, end: files.length, boundary });
  }
  const links: GraphFileLink[] = [];
  const seen = new Set<string>();
  while (links.length < linkTarget) {
    const from = Math.floor(next() * files.length);
    const source = files[from]!;
    const own = ranges.find((range) => from >= range.start && from < range.end)!;
    // Most calls stay inside their folder.
    const to = next() < 0.7 ? own.start + Math.floor(next() * (own.end - own.start)) : Math.floor(next() * files.length);
    const target = files[to]!;
    const kind: GraphEdgeKind =
      source.boundary === "ui" && target.boundary === "backend"
        ? "rpc"
        : source.language === "tsx" && next() < 0.3
          ? "render"
          : next() < 0.15
            ? "import"
            : "call";
    const key = `${from}>${to}:${kind}`;
    if (from === to || seen.has(key)) continue;
    seen.add(key);
    const ambiguous = next() < 0.08;
    links.push({ from, to, kind, resolved: ambiguous ? 0 : 1 + Math.floor(next() * 4), ambiguous: ambiguous ? 1 : 0 });
  }
  // One hub with more callers than a single inspect answer carries.
  for (let from = 100; from < 170; from += 1) {
    if (!seen.has(`${from}>1:call`)) links.push({ from, to: 1, kind: "call", resolved: 1, ambiguous: 0 });
  }
  return { files, links };
}

const baseName = (path: string): string => path.slice(path.lastIndexOf("/") + 1);
const fileOf = (target: string): string => target.split("#")[0]!;

export function mockSymbols(file: GraphFile): GraphSymbol[] {
  const stem = baseName(file.path).replace(/\.\w+$/, "");
  return Array.from({ length: file.symbols }, (_, index) => {
    const name = `${stem}_fn${index}`;
    return {
      id: `${file.path}#${name}`,
      name,
      kind: "function" as const,
      start_line: 3 + index * 12,
      end_line: 12 + index * 12,
      signature: file.language === "rust" ? `pub fn ${name}(input: &str) -> Result<()>` : `function ${name}(input: string)`,
      exported: index % 2 === 0,
      is_test: file.boundary === "test",
    };
  });
}

/** Text whose line numbers match the mock symbols. */
export function mockSource(file: GraphFile): string {
  const lines = Array.from({ length: Math.max(file.lines, file.symbols * 12 + 2) }, (_, index) => `// dòng ${index + 1}`);
  for (const symbol of mockSymbols(file)) lines[symbol.start_line - 1] = symbol.signature;
  return lines.join("\n");
}

export function createCodegraphMock(emit: (workspaceId: string, update: WorkspaceUpdate) => void): CodegraphHandlers {
  const graph = buildMockGraph();
  const byPath = new Map(graph.files.map((file, index) => [file.path, index]));
  let semantic: GraphSemanticState = "idle";
  let tracing = false;
  let snapshot = 1;
  let traces: GraphTraceSummary[] = [];

  const refOf = (index: number, symbol = 0): GraphNodeRef => {
    const file = graph.files[index]!;
    const item = mockSymbols(file)[symbol % Math.max(1, file.symbols)]!;
    return { file: file.path, symbol_id: item.id, name: item.name, line: item.start_line };
  };
  const indexOf = (target: string): number => {
    const index = byPath.get(fileOf(target));
    if (index === undefined) throw new Error(`Không có trong đồ thị: ${target}`);
    return index;
  };
  const edge = (link: GraphFileLink, order: number): GraphEdge => {
    const from = refOf(link.from, order);
    const to = refOf(link.to, order);
    return {
      from,
      to,
      kind: link.kind,
      status: link.resolved ? "resolved" : "ambiguous",
      basis: link.resolved ? (link.kind === "rpc" ? "rpc_name" : "import") : "name_only",
      line: from.line + 1 + (order % 5),
      snippet: `${to.name}(input)`,
      observed: tracing && order % 7 === 0,
    };
  };
  const edgesOf = (index: number, direction: "in" | "out"): GraphEdge[] =>
    graph.links.filter((link) => (direction === "in" ? link.to : link.from) === index).map(edge);
  const edgesFor = (target: string, direction: "in" | "out"): GraphEdge[] => {
    const all = edgesOf(indexOf(target), direction);
    if (!target.includes("#")) return all;
    return all.filter((item) => (direction === "in" ? item.to : item.from).symbol_id === target);
  };
  const callees = (index: number): number[] => graph.links.filter((link) => link.from === index).map((link) => link.to);

  return {
    "codegraph/status": () => ({
      state: "ready",
      snapshot,
      languages: [{ language: "rust", files: 566, symbols: 14000, calls: 110000, resolved: 62000, ambiguous: 9000, external: 39000 }],
      edges: graph.links.length,
      skipped: [{ path: "apps/desktop/src/generated/protocol.ts", reason: "file sinh tự động" }],
      skipped_total: 1,
      last_index_ms: 310,
      semantic,
      semantic_files: semantic === "ready" ? 566 : 0,
      trace_enabled: tracing,
    }),
    "codegraph/map": ({ include_tests }) => {
      if (include_tests) {
        const { files, links } = graph;
        return { snapshot, files, links, truncated: false, files_total: files.length };
      }
      const kept = new Map<number, number>();
      const files = graph.files.filter((file, index) => {
        if (file.boundary === "test") return false;
        kept.set(index, kept.size);
        return true;
      });
      const links = graph.links.flatMap((link) => {
        const from = kept.get(link.from);
        const to = kept.get(link.to);
        return from === undefined || to === undefined ? [] : [{ ...link, from, to }];
      });
      return { snapshot, files, links, truncated: false, files_total: files.length };
    },
    "codegraph/search": ({ query, limit }) => {
      const needle = query.toLowerCase();
      const hits = graph.files
        .flatMap((file) => [
          { node: { file: file.path, name: baseName(file.path), line: 1 }, boundary: file.boundary, score: 2, reason: "path" },
          ...mockSymbols(file).map((symbol) => ({
            node: { file: file.path, symbol_id: symbol.id, name: symbol.name, line: symbol.start_line },
            kind: symbol.kind,
            boundary: file.boundary,
            score: 1,
            reason: "name",
          })),
        ])
        .filter((hit) => `${hit.node.name} ${hit.node.file}`.toLowerCase().includes(needle));
      return { snapshot, hits: hits.slice(0, limit ?? 20), total: hits.length };
    },
    "codegraph/inspect": ({ target }) => {
      const file = graph.files[indexOf(target)]!;
      const incoming = edgesFor(target, "in");
      const outgoing = edgesFor(target, "out");
      const symbols = mockSymbols(file);
      return {
        snapshot,
        file,
        symbols: target.includes("#") ? symbols.filter((symbol) => symbol.id === target) : symbols,
        incoming: incoming.slice(0, 50),
        outgoing: outgoing.slice(0, 50),
        incoming_total: incoming.length,
        outgoing_total: outgoing.length,
      };
    },
    "codegraph/neighbors": ({ target, direction, kinds, limit, offset }) => {
      const wanted = new Set(kinds ?? []);
      const all = [
        ...(direction === "out" ? [] : edgesFor(target, "in")),
        ...(direction === "in" ? [] : edgesFor(target, "out")),
      ].filter((item) => wanted.size === 0 || wanted.has(item.kind));
      const start = offset ?? 0;
      const end = start + (limit ?? 100);
      return { snapshot, edges: all.slice(start, end), total: all.length, ...(end < all.length ? { next_offset: end } : {}) };
    },
    "codegraph/flow": ({ entry, depth, limit, goal }) => {
      const root = indexOf(entry);
      const steps: GraphFlowStep[] = [];
      const maxDepth = Math.min(depth ?? 3, 6);
      const walk = (index: number, level: number, parent: number | undefined, path: Set<number>): void => {
        for (const [order, callee] of callees(index).slice(0, level === 1 ? 4 : 2).entries()) {
          if (steps.length >= (limit ?? 40)) return;
          const at = steps.length;
          const cycle = path.has(callee);
          const stop = cycle ? ("cycle" as const) : level >= maxDepth ? ("depth" as const) : undefined;
          steps.push({
            index: at,
            ...(parent === undefined ? {} : { parent }),
            depth: level,
            node: refOf(callee, order),
            call_file: graph.files[index]!.path,
            call_line: 10 + at,
            kind: "call",
            status: order === 3 ? "ambiguous" : "resolved",
            control: order === 1 ? [{ kind: "if", label: "input.is_empty()", line: 9 + at }] : order === 2 ? [{ kind: "loop", label: "for item in items", line: 9 + at }] : [],
            awaited: order % 2 === 0,
            args: order === 0 ? ["&input"] : [`result_${at - 1}`, "options"],
            ...(order === 2 ? {} : { bound_to: `result_${at}` }),
            ...(stop ? { stop } : {}),
          });
          if (!stop) walk(callee, level + 1, at, new Set([...path, callee]));
        }
      };
      walk(root, 1, undefined, new Set([root]));
      if (goal) {
        // Keep only the chains that reach the goal, renumbered.
        const keep = new Set<number>();
        for (const step of steps) {
          if (step.node.symbol_id !== goal && step.node.file !== goal) continue;
          for (let at: number | undefined = step.index; at !== undefined; at = steps[at]!.parent) keep.add(at);
        }
        const renumbered = new Map([...keep].sort((a, b) => a - b).map((at, index) => [at, index]));
        steps.splice(
          0,
          steps.length,
          ...[...renumbered].map(([at, index]) => {
            const { parent, ...step } = steps[at]!;
            return { ...step, index, ...(parent === undefined ? {} : { parent: renumbered.get(parent)! }) };
          }),
        );
      }
      return {
        snapshot,
        entry: refOf(root, Number(entry.split("_fn")[1] ?? 0)),
        entry_params: ["input: &str"],
        steps,
        truncated: false,
      };
    },
    "codegraph/impact": ({ targets }) => {
      const roots = (targets?.length ? targets : [graph.files[3]!.path, graph.files[40]!.path]).map(indexOf);
      const changed = roots.map((index) => refOf(index));
      const items: GraphImpactItem[] = [];
      const seen = new Set(roots);
      let frontier = roots.map((index) => ({ index, path: [refOf(index)] }));
      for (const level of ["direct", "indirect"] as const) {
        const following: typeof frontier = [];
        for (const from of frontier) {
          for (const link of graph.links) {
            if (link.to !== from.index || seen.has(link.from) || items.length >= 80) continue;
            seen.add(link.from);
            const node = refOf(link.from);
            const path = [node, ...from.path];
            items.push({ node, level, is_test: graph.files[link.from]!.boundary === "test", certain: link.resolved > 0, path });
            following.push({ index: link.from, path });
          }
        }
        frontier = following;
      }
      return { snapshot, changed, items, total: items.length, truncated: items.length >= 80 };
    },
    "codegraph/semantic_refresh": () => {
      semantic = "running";
      // The real run takes minutes; the mock finishes shortly and announces it.
      setTimeout(() => {
        semantic = "ready";
        // The new snapshot also brings one new file, so a delta can be seen.
        const path = `crates/agent/src/added_${snapshot}.rs`;
        snapshot += 1;
        byPath.set(path, graph.files.length);
        graph.files.push({ path, language: "rust", boundary: "backend", lines: 40, symbols: 2, partial: false });
        emit("*", { type: "codegraph_changed", snapshot, state: "ready", semantic, changed_files: [path] });
      }, 1500);
      return { semantic };
    },
    "codegraph/trace_control": ({ enabled }) => {
      tracing = enabled;
      if (enabled && traces.length === 0) {
        traces = [
          { trace_id: "trace-1", name: "turn", started_ms: 1_700_000_000_000, duration_us: 1_840_000, spans: 5, dropped_spans: 2, error: true },
          { trace_id: "trace-2", name: "fs/read", started_ms: 1_700_000_100_000, duration_us: 3_200, spans: 1, dropped_spans: 0, error: false },
        ];
      }
      return { enabled };
    },
    "codegraph/trace_list": () => ({ traces }),
    "codegraph/trace_get": ({ trace_id }) => {
      const summary = traces.find((item) => item.trace_id === trace_id);
      if (!summary) throw new Error(`Không có trace ${trace_id}`);
      const span = (span_id: number, parent_id: number | undefined, name: string, category: string, start_us: number, duration_us: number, extra: Partial<GraphTraceSpan> = {}): GraphTraceSpan => ({
        span_id,
        ...(parent_id === undefined ? {} : { parent_id }),
        name,
        category,
        start_us,
        duration_us,
        error: false,
        ...extra,
      });
      const spans =
        trace_id === "trace-1"
          ? [
              span(1, undefined, "turn", "turn", 0, 1_840_000),
              span(2, 1, "model", "model", 4_000, 900_000),
              span(3, 1, "tool.read_file", "tool", 910_000, 12_000, { node: refOf(2) }),
              span(4, 1, "tool.exec", "tool", 930_000, 800_000, { error: true, node: refOf(30) }),
              span(5, 4, "index", "index", 940_000, 40_000),
            ]
          : [span(1, undefined, "fs/read", "rpc", 0, 3_200, { node: refOf(8) })];
      return { summary, build: "mock", spans };
    },
  };
}
