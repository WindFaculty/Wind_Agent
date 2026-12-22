import { create } from "zustand";
import type {
  CodegraphFlowResult,
  CodegraphImpactResult,
  CodegraphInspectResult,
  CodegraphMapResult,
  CodegraphSearchResult,
  CodegraphStatusResult,
  CodegraphTraceGetResult,
  CodegraphTraceListResult,
  GraphBoundary,
  GraphEdgeKind,
  GraphNodeRef,
} from "../generated/protocol";
import type { HostClient } from "../ipc/host";

export type CodegraphMode = "map" | "flow" | "runtime" | "impact";
export type FlowView = "order" | "data";

export const EDGE_KINDS: GraphEdgeKind[] = ["call", "render", "rpc", "import", "emit", "subscribe"];
export const BOUNDARIES: GraphBoundary[] = ["ui", "ipc", "backend", "shared", "tooling", "test"];

export interface GraphFilters {
  kinds: GraphEdgeKind[];
  boundaries: GraphBoundary[];
  showTests: boolean;
  resolvedOnly: boolean;
}

/** `target` is a file path or a symbol id; it survives mode changes. */
export interface GraphSelection {
  target: string;
  file: string;
  name: string;
  line: number;
}

export interface Slot<T> {
  data?: T;
  loading: boolean;
  error?: string;
}

interface Slots {
  status: CodegraphStatusResult;
  map: CodegraphMapResult;
  inspect: CodegraphInspectResult;
  search: CodegraphSearchResult;
  flow: CodegraphFlowResult;
  impact: CodegraphImpactResult;
  traces: CodegraphTraceListResult;
  goal: CodegraphSearchResult;
  trace: CodegraphTraceGetResult;
}
export type SlotName = keyof Slots;
type SlotState = { [K in SlotName]: Slot<Slots[K]> };

export interface CodegraphState extends SlotState {
  workspaceId?: string;
  mode: CodegraphMode;
  selection?: GraphSelection;
  filters: GraphFilters;
  query: string;
  flowView: FlowView;
  /** 1 to 12 calls deep. */
  flowDepth: number;
  flowGoal?: { target: string; label: string };
  goalQuery: string;
  /** What the shown impact result was computed from. */
  impactTargets: string[];
  actionError?: string;
  panels: Panels;

  togglePanel(panel: keyof Panels): void;
  open(workspaceId: string): void;
  setMode(mode: CodegraphMode): void;
  setFlowView(view: FlowView): void;
  setFilters(patch: Partial<GraphFilters>): void;
  refresh(host: HostClient): Promise<void>;
  loadMap(host: HostClient): Promise<void>;
  select(host: HostClient, selection: GraphSelection | undefined): Promise<void>;
  runSearch(host: HostClient, query: string): Promise<void>;
  expandEdges(host: HostClient, direction: "in" | "out"): Promise<void>;
  loadFlow(host: HostClient, entry: string): Promise<void>;
  searchGoal(host: HostClient, query: string): Promise<void>;
  setFlowOptions(host: HostClient, patch: { depth?: number; goal?: { target: string; label: string } | null }): Promise<void>;
  loadImpact(host: HostClient, targets: string[]): Promise<void>;
  loadTraces(host: HostClient): Promise<void>;
  loadTrace(host: HostClient, traceId: string): Promise<void>;
  setTracing(host: HostClient, enabled: boolean): Promise<void>;
  refreshSemantic(host: HostClient): Promise<void>;
}

/** The detail panel is on and has something to say; empty, it would only take room. */
export function detailShown(panels: { detail: boolean }, selection: GraphSelection | undefined): boolean {
  return panels.detail && selection !== undefined;
}

export function selectionOf(node: GraphNodeRef): GraphSelection {
  return { target: node.symbol_id ?? node.file, file: node.file, name: node.name, line: node.line };
}

export function fileSelection(path: string): GraphSelection {
  return { target: path, file: path, name: path.slice(path.lastIndexOf("/") + 1), line: 1 };
}

export interface Panels {
  list: boolean;
  detail: boolean;
}

const PANELS_KEY = "windagent.codegraph.panels";

function savedPanels(): Panels {
  try {
    const saved = JSON.parse(globalThis.localStorage?.getItem(PANELS_KEY) ?? "{}") as Partial<Panels>;
    return { list: saved.list !== false, detail: saved.detail !== false };
  } catch {
    return { list: true, detail: true };
  }
}

const idle = { loading: false } as const;

function emptySlots(): SlotState {
  return {
    status: idle,
    map: idle,
    inspect: idle,
    search: idle,
    flow: idle,
    impact: idle,
    traces: idle,
    goal: idle,
    trace: idle,
  };
}

/** A late answer is dropped when a newer request for the same slot exists. */
const sequence: Partial<Record<SlotName, number>> = {};

function invalidate(...names: SlotName[]): void {
  for (const name of names) sequence[name] = (sequence[name] ?? 0) + 1;
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export const useCodegraphStore = create<CodegraphState>()((set, get) => {
  async function load<K extends SlotName>(name: K, request: () => Promise<Slots[K]>): Promise<void> {
    invalidate(name);
    const ticket = sequence[name];
    set({ [name]: { data: get()[name].data, loading: true } } as Partial<CodegraphState>);
    try {
      const data = await request();
      if (sequence[name] !== ticket) return;
      set({ [name]: { data, loading: false } } as Partial<CodegraphState>);
    } catch (error) {
      if (sequence[name] !== ticket) return;
      set({ [name]: { data: get()[name].data, loading: false, error: message(error) } } as Partial<CodegraphState>);
    }
  }

  async function act(action: () => Promise<void>): Promise<void> {
    set({ actionError: undefined });
    try {
      await action();
    } catch (error) {
      set({ actionError: message(error) });
    }
  }

  return {
    ...emptySlots(),
    mode: "map",
    filters: { kinds: [...EDGE_KINDS], boundaries: [...BOUNDARIES], showTests: false, resolvedOnly: false },
    query: "",
    flowView: "order",
    flowDepth: 5,
    goalQuery: "",
    impactTargets: [],
    panels: savedPanels(),

    togglePanel(panel) {
      const panels = { ...get().panels, [panel]: !get().panels[panel] };
      set({ panels });
      try {
        globalThis.localStorage?.setItem(PANELS_KEY, JSON.stringify(panels));
      } catch {
        // Storage can be unavailable; the choice then lasts for this run only.
      }
    },

    open(workspaceId) {
      if (get().workspaceId === workspaceId) return;
      invalidate(...(Object.keys(emptySlots()) as SlotName[]));
      set({ ...emptySlots(), workspaceId, selection: undefined, query: "", goalQuery: "", flowGoal: undefined, impactTargets: [], actionError: undefined });
    },

    setMode(mode) {
      set({ mode });
    },

    setFlowView(flowView) {
      set({ flowView });
    },

    setFilters(patch) {
      set({ filters: { ...get().filters, ...patch } });
    },

    async refresh(host) {
      const workspace_id = get().workspaceId;
      if (!workspace_id) return;
      await load("status", () => host.call("codegraph/status", { workspace_id }));
    },

    async loadMap(host) {
      const workspace_id = get().workspaceId;
      if (!workspace_id) return;
      const include_tests = get().filters.showTests;
      await load("map", () => host.call("codegraph/map", { workspace_id, include_tests }));
    },

    async select(host, selection) {
      const workspace_id = get().workspaceId;
      const changed = get().selection?.target !== selection?.target;
      set({ selection });
      if (!selection || !workspace_id) {
        invalidate("inspect");
        set({ inspect: idle });
        return;
      }
      if (changed) set({ inspect: idle });
      await load("inspect", () => host.call("codegraph/inspect", { workspace_id, target: selection.target }));
    },

    async expandEdges(host, direction) {
      const { workspaceId: workspace_id, selection } = get();
      if (!workspace_id || !selection) return;
      const before = get().inspect.data;
      await act(async () => {
        const more = await host.call("codegraph/neighbors", { workspace_id, target: selection.target, direction, limit: 500 });
        // A newer inspect answer already replaced the list being extended.
        if (!before || get().inspect.data !== before) return;
        const data = direction === "in" ? { ...before, incoming: more.edges } : { ...before, outgoing: more.edges };
        set({ inspect: { data, loading: false } });
      });
    },

    async runSearch(host, query) {
      set({ query });
      const workspace_id = get().workspaceId;
      if (!workspace_id || !query.trim()) {
        invalidate("search");
        set({ search: idle });
        return;
      }
      await load("search", () => host.call("codegraph/search", { workspace_id, query: query.trim(), limit: 30 }));
    },

    async loadFlow(host, entry) {
      const { workspaceId: workspace_id, flowDepth: depth, flowGoal } = get();
      if (!workspace_id) return;
      if (get().flow.data?.entry.symbol_id !== entry) set({ flow: idle });
      await load("flow", () =>
        host.call("codegraph/flow", { workspace_id, entry, depth, ...(flowGoal ? { goal: flowGoal.target } : {}) }),
      );
    },

    async searchGoal(host, goalQuery) {
      set({ goalQuery });
      const workspace_id = get().workspaceId;
      if (!workspace_id || !goalQuery.trim()) {
        invalidate("goal");
        set({ goal: idle });
        return;
      }
      await load("goal", () => host.call("codegraph/search", { workspace_id, query: goalQuery.trim(), limit: 10 }));
    },

    async setFlowOptions(host, { depth, goal }) {
      if (depth !== undefined) set({ flowDepth: Math.min(12, Math.max(1, Math.round(depth))) });
      if (goal !== undefined) {
        invalidate("goal");
        set({ flowGoal: goal ?? undefined, goalQuery: "", goal: idle });
      }
      const entry = get().flow.data?.entry.symbol_id;
      if (entry) await get().loadFlow(host, entry);
    },

    async loadImpact(host, targets) {
      const workspace_id = get().workspaceId;
      if (!workspace_id) return;
      set({ impact: idle, impactTargets: targets });
      await load("impact", () => host.call("codegraph/impact", { workspace_id, targets }));
    },

    async loadTraces(host) {
      await load("traces", () => host.call("codegraph/trace_list", {}));
    },

    async loadTrace(host, trace_id) {
      const workspace_id = get().workspaceId;
      set({ trace: idle });
      await load("trace", () =>
        host.call("codegraph/trace_get", { trace_id, ...(workspace_id ? { workspace_id } : {}) }),
      );
    },

    async setTracing(host, enabled) {
      await act(async () => {
        await host.call("codegraph/trace_control", { enabled });
        await get().refresh(host);
        await get().loadTraces(host);
      });
    },

    async refreshSemantic(host) {
      const workspace_id = get().workspaceId;
      if (!workspace_id) return;
      await act(async () => {
        await host.call("codegraph/semantic_refresh", { workspace_id });
        await get().refresh(host);
      });
    },
  };
});
