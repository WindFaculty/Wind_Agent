/**
 * The code graph, traces and language servers of the sample workspace. The
 * graph is a small fixed set of files and calls described below; queries run
 * against it with the same shapes as the real host.
 */
import type {
  GraphBoundary,
  GraphEdge,
  GraphEdgeKind,
  GraphFile,
  GraphFlowStep,
  GraphNodeRef,
  GraphSymbol,
  GraphSymbolKind,
  TraceGetResult,
} from "../../generated/types";
import { fail, invalid } from "../fail";
import type { Handlers } from "../server";
import type { Store } from "../state";
import { workspaceExists } from "./workspace";

interface MockFile {
  file: GraphFile;
  boundary: GraphBoundary;
  symbols: GraphSymbol[];
}

interface CodeState {
  traceEnabled: boolean;
  traces: TraceGetResult[];
}

const states = new WeakMap<Store, CodeState>();

function stateOf(store: Store): CodeState {
  let state = states.get(store);
  if (!state) {
    state = { traceEnabled: false, traces: [] };
    states.set(store, state);
  }
  return state;
}

const SNAPSHOT = 1;

function symbol(
  file: string,
  name: string,
  kind: GraphSymbolKind,
  start: number,
  end: number,
  signature: string,
): GraphSymbol {
  return {
    id: `${file}#${name}`,
    name,
    kind,
    start_line: start,
    end_line: end,
    signature,
    exported: true,
    is_test: false,
  };
}

const FILES: MockFile[] = [
  {
    file: { path: "src/api/client.ts", language: "typescript", boundary: "shared", lines: 5, symbols: 1, partial: false },
    boundary: "shared",
    symbols: [symbol("src/api/client.ts", "client", "constant", 1, 5, "export const client")],
  },
  {
    file: { path: "src/app/AppShell.tsx", language: "tsx", boundary: "ui", lines: 10, symbols: 1, partial: false },
    boundary: "ui",
    symbols: [symbol("src/app/AppShell.tsx", "AppShell", "component", 1, 10, "export function AppShell()")],
  },
  {
    file: { path: "src/auth/guard.ts", language: "typescript", boundary: "backend", lines: 4, symbols: 1, partial: false },
    boundary: "backend",
    symbols: [symbol("src/auth/guard.ts", "guard", "function", 1, 4, "export function guard(token: string | undefined)")],
  },
  {
    file: { path: "src/auth/session.ts", language: "typescript", boundary: "backend", lines: 3, symbols: 1, partial: false },
    boundary: "backend",
    symbols: [symbol("src/auth/session.ts", "refresh", "function", 1, 3, "export function refresh(token: string)")],
  },
];

function fileNode(path: string): GraphNodeRef {
  return { file: path, name: path.slice(path.lastIndexOf("/") + 1), line: 1 };
}

function symbolNode(file: MockFile, item: GraphSymbol): GraphNodeRef {
  return { file: file.file.path, symbol_id: item.id, name: item.name, line: item.start_line };
}

function findFile(path: string): MockFile | undefined {
  return FILES.find((entry) => entry.file.path === path);
}

function findSymbol(id: string): { file: MockFile; symbol: GraphSymbol } | undefined {
  for (const file of FILES) {
    const found = file.symbols.find((item) => item.id === id);
    if (found) return { file, symbol: found };
  }
  return undefined;
}

function nodeOf(id: string): GraphNodeRef {
  const found = findSymbol(id);
  return found && found.symbol ? symbolNode(found.file, found.symbol) : fileNode(id);
}

const EDGES: GraphEdge[] = [
  {
    from: nodeOf("src/auth/session.ts#refresh"),
    to: nodeOf("src/api/client.ts#client"),
    kind: "call",
    status: "resolved",
    basis: "import",
    line: 2,
    snippet: "client.post('/refresh', { token })",
    observed: false,
  },
  {
    from: nodeOf("src/auth/guard.ts#guard"),
    to: nodeOf("src/auth/session.ts#refresh"),
    kind: "call",
    status: "resolved",
    basis: "import",
    line: 3,
    snippet: "refresh()",
    observed: false,
  },
  {
    from: nodeOf("src/app/AppShell.tsx#AppShell"),
    to: nodeOf("src/auth/guard.ts#guard"),
    kind: "call",
    status: "resolved",
    basis: "import",
    line: 6,
    snippet: "guard(token)",
    observed: false,
  },
];

function requireWorkspace(store: Store, workspaceId: string): void {
  if (!workspaceExists(store, workspaceId)) fail("not_found", "Không tìm thấy workspace.");
}

function unknownTarget(target: string): never {
  fail("invalid_params", `Không tìm thấy đối tượng trong đồ thị mã \`${target}\`. Kiểm tra lại đường dẫn hoặc mã ký hiệu.`);
}

function resolveTarget(target: string): { file: MockFile; symbol?: GraphSymbol } {
  const file = findFile(target);
  if (file) return { file };
  const found = findSymbol(target);
  if (found) return found;
  const suffix = target.includes("#") ? target.slice(target.indexOf("#") + 1) : target;
  const matches = FILES.flatMap((entry) =>
    entry.symbols.filter((item) => item.id.slice(item.id.indexOf("#") + 1) === suffix).map((item) => ({ file: entry, symbol: item })),
  );
  if (matches.length === 1) {
    const only = matches[0];
    if (only) return only;
  }
  return unknownTarget(target);
}

function touch(edge: GraphEdge, target: string): boolean {
  return target.includes("#")
    ? edge.from.symbol_id === target || edge.to.symbol_id === target
    : edge.from.file === target || edge.to.file === target;
}

export const codeHandlers = {
  "code.graph.status": ({ workspace_id }, { host }) => {
    requireWorkspace(host.store, workspace_id);
    const state = stateOf(host.store);
    return {
      state: "ready",
      snapshot: SNAPSHOT,
      languages: [
        { language: "typescript", files: 3, symbols: 3, calls: 2, resolved: 2, ambiguous: 0, external: 0 },
        { language: "tsx", files: 1, symbols: 1, calls: 1, resolved: 1, ambiguous: 0, external: 0 },
      ],
      edges: EDGES.length,
      skipped: [],
      skipped_total: 0,
      last_index_ms: 1,
      semantic: "unavailable",
      semantic_files: 0,
      trace_enabled: state.traceEnabled,
    };
  },
  "code.graph.map": (params, { host }) => {
    requireWorkspace(host.store, params.workspace_id);
    const prefix = params.path?.replace(/\/+$/, "");
    const matched = FILES.filter(
      (entry) => !prefix || entry.file.path === prefix || entry.file.path.startsWith(`${prefix}/`),
    );
    const includeTests = params.include_tests === true;
    const files = matched.filter((entry) => includeTests || entry.symbols.every((item) => !item.is_test));
    const indexOf = new Map(files.map((entry, at) => [entry.file.path, at]));
    const links = new Map<string, { from: number; to: number; kind: GraphEdgeKind; resolved: number; ambiguous: number }>();
    for (const edge of EDGES) {
      const from = indexOf.get(edge.from.file);
      const to = indexOf.get(edge.to.file);
      if (from === undefined || to === undefined) continue;
      const key = `${from}|${to}|${edge.kind}`;
      const link = links.get(key) ?? { from, to, kind: edge.kind, resolved: 0, ambiguous: 0 };
      if (edge.status === "resolved") link.resolved += 1;
      else link.ambiguous += 1;
      links.set(key, link);
    }
    return {
      snapshot: SNAPSHOT,
      files: files.map((entry) => entry.file),
      links: [...links.values()],
      truncated: false,
      files_total: files.length,
    };
  },
  "code.graph.search": (params, { host }) => {
    requireWorkspace(host.store, params.workspace_id);
    const query = params.query.trim().toLowerCase();
    if (!query) invalid("query", "Chuỗi tìm kiếm không được để trống.");
    const limit = params.limit ?? 20;
    if (limit < 1) invalid("limit", "limit phải ít nhất là 1.");
    const size = Math.min(limit, 200);
    const hits: {
      node: GraphNodeRef;
      kind?: GraphSymbolKind;
      boundary: GraphBoundary;
      score: number;
      reason: string;
    }[] = [];
    for (const entry of FILES) {
      for (const item of entry.symbols) {
        const name = item.name.toLowerCase();
        const id = item.id.toLowerCase();
        if (!name.includes(query) && !id.includes(query)) continue;
        const exact = name === query;
        hits.push({
          node: symbolNode(entry, item),
          kind: item.kind,
          boundary: entry.boundary,
          score: exact ? 1000 : 600,
          reason: exact ? "exact name" : "name",
        });
      }
      if (entry.file.path.toLowerCase().includes(query)) {
        hits.push({
          node: fileNode(entry.file.path),
          boundary: entry.boundary,
          score: 300,
          reason: "path",
        });
      }
    }
    hits.sort((a, b) => b.score - a.score || a.node.file.localeCompare(b.node.file, "en") || a.node.name.localeCompare(b.node.name, "en"));
    return { snapshot: SNAPSHOT, hits: hits.slice(0, size), total: hits.length };
  },
  "code.graph.inspect": (params, { host }) => {
    requireWorkspace(host.store, params.workspace_id);
    const target = resolveTarget(params.target);
    const symbols = target.symbol ? [target.symbol] : target.file.symbols;
    const incoming = EDGES.filter((edge) => touch(edge, params.target));
    const outgoing = EDGES.filter((edge) => target.symbol ? edge.from.symbol_id === target.symbol.id : edge.from.file === target.file.file.path);
    const incomingOnly = incoming.filter((edge) => target.symbol ? edge.to.symbol_id === target.symbol.id : edge.to.file === target.file.file.path);
    return {
      snapshot: SNAPSHOT,
      file: target.file.file,
      symbols,
      incoming: incomingOnly,
      outgoing,
      incoming_total: incomingOnly.length,
      outgoing_total: outgoing.length,
    };
  },
  "code.graph.neighbors": (params, { host }) => {
    requireWorkspace(host.store, params.workspace_id);
    const depth = params.depth ?? 1;
    if (depth < 1 || depth > 4) invalid("depth", "depth phải từ 1 đến 4.");
    const limit = params.limit ?? 100;
    if (limit < 1 || limit > 500) invalid("limit", "limit phải từ 1 đến 500.");
    const offset = params.offset ?? 0;
    resolveTarget(params.target);
    const kinds = params.kinds ?? [];
    const edges = EDGES.filter(
      (edge) =>
        (kinds.length === 0 || kinds.includes(edge.kind)) &&
        (params.direction === "in"
          ? touch({ ...edge, from: edge.to }, params.target)
          : params.direction === "out"
            ? (params.target.includes("#") ? edge.from.symbol_id === params.target : edge.from.file === params.target)
            : touch(edge, params.target)),
    ).sort((a, b) => a.from.file.localeCompare(b.from.file, "en") || a.line - b.line);
    const total = edges.length;
    const page = edges.slice(offset, offset + limit);
    const next = offset + page.length;
    return {
      snapshot: SNAPSHOT,
      edges: page,
      total,
      ...(next < total && { next_offset: next }),
    };
  },
  "code.graph.flow": (params, { host }) => {
    requireWorkspace(host.store, params.workspace_id);
    const depth = params.depth ?? 5;
    if (depth < 1 || depth > 12) invalid("depth", "depth phải từ 1 đến 12.");
    const limit = params.limit ?? 120;
    if (limit < 1 || limit > 400) invalid("limit", "limit phải từ 1 đến 400.");
    if (findFile(params.entry)) invalid("entry", "entry phải là mã ký hiệu trong đồ thị mã.");
    const target = resolveTarget(params.entry);
    if (!target.symbol) invalid("entry", "entry phải là mã ký hiệu trong đồ thị mã.");
    if (params.goal !== undefined) resolveTarget(params.goal);
    const steps: GraphFlowStep[] = [];
    let truncated = false;
    const walk = (id: string, parent: number | undefined, level: number, trail: Set<string>) => {
      if (level > depth) return;
      for (const edge of EDGES) {
        if (edge.from.symbol_id !== id) continue;
        if (steps.length >= limit) {
          truncated = true;
          return;
        }
        const index = steps.length;
        const cycled = edge.to.symbol_id !== undefined && trail.has(edge.to.symbol_id);
        steps.push({
          index,
          ...(parent !== undefined && { parent }),
          depth: level,
          node: edge.to,
          call_file: edge.from.file,
          call_line: edge.line,
          kind: edge.kind,
          status: edge.status,
          control: [],
          awaited: false,
          args: [],
          ...(cycled && { stop: "cycle" as const }),
          observed: edge.observed,
        });
        if (!cycled && edge.to.symbol_id !== undefined && params.include_external !== false) {
          const nextTrail = new Set(trail);
          nextTrail.add(id);
          walk(edge.to.symbol_id, index, level + 1, nextTrail);
        }
      }
    };
    walk(target.symbol.id, undefined, 1, new Set());
    return {
      snapshot: SNAPSHOT,
      entry: symbolNode(target.file, target.symbol),
      entry_params: [],
      steps,
      truncated,
    };
  },
  "code.graph.impact": (params, { host }) => {
    requireWorkspace(host.store, params.workspace_id);
    const depth = params.depth ?? 3;
    if (depth < 1 || depth > 6) invalid("depth", "depth phải từ 1 đến 6.");
    const limit = params.limit ?? 200;
    if (limit < 1 || limit > 500) invalid("limit", "limit phải từ 1 đến 500.");
    const targets = params.targets ?? [];
    if (targets.length === 0) {
      return { snapshot: SNAPSHOT, changed: [], items: [], total: 0, truncated: false };
    }
    const changed: GraphNodeRef[] = [];
    const seen = new Map<string, { node: GraphNodeRef; level: "direct" | "indirect"; certain: boolean; path: GraphNodeRef[] }>();
    for (const text of targets) {
      const target = resolveTarget(text);
      const changedNode = target.symbol ? symbolNode(target.file, target.symbol) : fileNode(target.file.file.path);
      changed.push(changedNode);
      const ids = target.symbol ? [target.symbol.id] : target.file.symbols.map((item) => item.id);
      for (const id of ids) {
        let frontier = [id];
        for (let level = 1; level <= depth; level += 1) {
          const next: string[] = [];
          for (const edge of EDGES) {
            if (edge.to.symbol_id === undefined || !frontier.includes(edge.to.symbol_id)) continue;
            if (edge.from.symbol_id === undefined) continue;
            const fromId = edge.from.symbol_id;
            if (seen.has(fromId) || fromId === id) continue;
            seen.set(fromId, {
              node: edge.from,
              level: level === 1 ? "direct" : "indirect",
              certain: edge.status === "resolved",
              path: [edge.from, nodeOf(id)],
            });
            next.push(fromId);
          }
          frontier = next;
        }
      }
    }
    const items = [...seen.values()].slice(0, limit).map((item) => ({
      node: item.node,
      level: item.level,
      is_test: false,
      certain: item.certain,
      path: item.path,
    }));
    return {
      snapshot: SNAPSHOT,
      changed,
      items,
      total: seen.size,
      truncated: seen.size > items.length,
    };
  },
  "code.graph.refresh": ({ workspace_id }, { host }) => {
    requireWorkspace(host.store, workspace_id);
    const job_id = host.jobs.start("code.graph.refresh", "Phân tích kiểu cho đồ thị mã", () => ({
      semantic: "unavailable",
    }));
    return { job_id };
  },
  "code.trace.control": ({ enabled }, { host }) => {
    const state = stateOf(host.store);
    state.traceEnabled = enabled;
    return { enabled: state.traceEnabled };
  },
  "code.trace.list": (_params, { host }) => ({ items: stateOf(host.store).traces.map((trace) => trace.summary) }),
  "code.trace.get": ({ trace_id }, { host }) => {
    const trace = stateOf(host.store).traces.find((entry) => entry.summary.trace_id === trace_id);
    if (!trace) fail("not_found", "Không tìm thấy dấu vết này.", { state: trace_id });
    return trace;
  },
  "code.lsp.install": (params, { host }) => {
    const language = params.language;
    const job_id = host.jobs.start("code.lsp.install", "Cài máy chủ ngôn ngữ", () => ({
      language,
      path: `D:/du-an/Wind_Agent/.lsp/${language}`,
      version: "mock",
      downloaded: false,
      artifacts: [],
    }));
    return { job_id };
  },
} satisfies Handlers;
