import type {
  ContentBlock,
  ErrorCode,
  FsReadResult,
  FsTreeEntry,
  FsTreeResult,
  ModelCatalogEntry,
  ModelRef,
  SessionItem,
  SessionLoadResult,
  SessionSummary,
  SessionUpdate,
  VersionToken,
} from "../../generated/protocol";
import { RpcCallError, type Method, type MethodTypes, type UpdateEnvelope } from "../client";
import type { HostClient } from "../host";
import {
  AGENT_REPLY,
  FIXTURE_FILES,
  FIXTURE_ROOT,
  MOCK_MARKER,
  SECOND_FIXTURE_ROOT,
  isSecretPath,
} from "./fixtures";

interface MockFile {
  content: string;
  version: VersionToken;
}

interface MockWorkspace {
  workspaceId: string;
  name: string;
  root: string;
  storageMode: "app_data" | "workspace";
  isOpen: boolean;
  openedMs: number;
  files: Map<string, MockFile>;
  nextSeq: number;
  lockedBy?: string;
}

interface MockSession {
  sessionId: string;
  workspaceId: string;
  title?: string;
  modelRef: ModelRef;
  updatedMs: number;
  events: SessionItem[];
  nextSeq: number;
  activeTurnId?: string;
}

interface MockStream {
  sessionId: string;
  turnId: string;
  queue: SessionUpdate[];
  timer: ReturnType<typeof setTimeout> | null;
  cancelled: boolean;
}

interface MockState {
  workspaces: Map<string, MockWorkspace>;
  sessions: Map<string, MockSession>;
  streams: Map<string, MockStream>;
  subscribers: Set<(update: UpdateEnvelope) => void>;
  opening: number;
  turns: number;
  changesets: number;
  clock: number;
}

const MODELS: ModelCatalogEntry[] = [
  {
    provider_id: "nvidia",
    model_id: "minimaxai/minimax-m3.1-flash",
    display_name: "MiniMax M3.1 Flash",
    protocol: "openai_chat",
    context_window: 262_144,
    supports_tools: true,
    supports_reasoning: true,
    has_key: true,
  },
  {
    provider_id: "openrouter",
    model_id: "recursive/flint-v1.1:free",
    display_name: "Flint v1.1 (free)",
    protocol: "openai_chat",
    context_window: 262_144,
    max_output_tokens: 235_929,
    supports_tools: true,
    supports_reasoning: true,
    has_key: true,
  },
];

function checksum(content: string): string {
  // Mock-only checksum: the browser has no synchronous SHA-256, and version
  // equality is all the conflict flow needs.
  let hash = 0x811c9dc5;
  for (let index = 0; index < content.length; index += 1) {
    hash ^= content.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash.toString(16).padStart(8, "0").repeat(8);
}

function mockError(message: string, data: ErrorCode, code = -32010): RpcCallError {
  return new RpcCallError({ code, message, data });
}

function slug(text: string): string {
  const base = text.split(/[\\/]/).filter(Boolean).pop() ?? "workspace";
  return base.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "workspace";
}

function buildFiles(clock: () => number): Map<string, MockFile> {
  return new Map(
    FIXTURE_FILES.map((file) => [
      file.path,
      {
        content: file.content,
        version: {
          sha256: checksum(file.content),
          size: new TextEncoder().encode(file.content).length,
          mtime_ms: clock(),
        },
      },
    ]),
  );
}

function createWorkspace(state: MockState, root: string): MockWorkspace {
  const workspaceId = `ws-${slug(root)}`;
  const workspace: MockWorkspace = {
    workspaceId,
    name: slug(root),
    root,
    storageMode: "app_data",
    isOpen: false,
    openedMs: 0,
    files: buildFiles(() => (state.clock += 1)),
    nextSeq: 1,
  };
  state.workspaces.set(workspaceId, workspace);
  return workspace;
}

function notify(state: MockState, update: UpdateEnvelope): void {
  for (const subscriber of state.subscribers) {
    subscriber(update);
  }
}

function emitSession(state: MockState, session: MockSession, update: SessionUpdate): void {
  const seq = session.nextSeq;
  session.nextSeq += 1;
  session.events.push({ seq, update });
  session.updatedMs = Date.now();
  notify(state, {
    method: "session/update",
    params: { session_id: session.sessionId, seq, update },
  });
}

function emitWorkspace(
  state: MockState,
  workspace: MockWorkspace,
  update: Extract<UpdateEnvelope, { method: "workspace/update" }>["params"]["update"],
): void {
  const seq = workspace.nextSeq;
  workspace.nextSeq += 1;
  notify(state, {
    method: "workspace/update",
    params: { workspace_id: workspace.workspaceId, seq, update },
  });
}

function sumWorkspace(state: MockState, workspace: MockWorkspace): SessionSummary[] {
  return [...state.sessions.values()]
    .filter((session) => session.workspaceId === workspace.workspaceId)
    .sort((left, right) => right.updatedMs - left.updatedMs)
    .map((session) => ({
      session_id: session.sessionId,
      workspace_id: session.workspaceId,
      ...(session.title === undefined ? {} : { title: session.title }),
      updated_ms: session.updatedMs,
    }));
}

function workspaceSummary(workspace: MockWorkspace) {
  return {
    workspace_id: workspace.workspaceId,
    root: workspace.root,
    name: workspace.name,
    storage_mode: workspace.storageMode,
    is_open: workspace.isOpen,
  };
}

function treeFor(workspace: MockWorkspace, path: string, depth: number): FsTreeEntry[] {
  const prefix = path === "" ? "" : `${path.replace(/\/+$/, "")}/`;
  const entries = new Map<string, FsTreeEntry>();
  for (const filePath of workspace.files.keys()) {
    if (!filePath.startsWith(prefix)) continue;
    const rest = filePath.slice(prefix.length);
    const slash = rest.indexOf("/");
    const entryPath = slash === -1 ? filePath : `${prefix}${rest.slice(0, slash)}`;
    entries.set(entryPath, {
      path: entryPath,
      kind: slash === -1 ? "file" : "directory",
      is_secret: slash === -1 && isSecretPath(entryPath),
      is_ignored: entryPath === "dist" || entryPath.startsWith("dist/"),
    });
  }
  const direct = [...entries.values()].sort((left, right) => {
    if (left.kind !== right.kind) return left.kind === "directory" ? -1 : 1;
    return left.path.localeCompare(right.path);
  });
  if (depth <= 1) return direct;
  const nested: FsTreeEntry[] = [];
  for (const entry of direct) {
    if (entry.kind === "directory") nested.push(...treeFor(workspace, entry.path, depth - 1));
  }
  return [...direct, ...nested];
}

function readFile(state: MockState, workspace: MockWorkspace, path: string): FsReadResult {
  const file = workspace.files.get(path);
  if (!file) throw mockError(`Không tìm thấy tệp ${path}`, { code: "not_found" });
  const eol = file.content.includes("\r\n") ? "\r\n" : "\n";
  return {
    content: file.content,
    version: file.version,
    encoding: "utf-8",
    eol,
    bom: false,
    total_lines: file.content.split("\n").length,
    truncated: false,
  };
}

function chunkText(text: string, parts: number): string[] {
  if (text.length === 0) return [];
  const count = Math.min(parts, text.length);
  return Array.from({ length: count }, (_, index) =>
    text.slice(Math.floor((index * text.length) / count), Math.floor(((index + 1) * text.length) / count)),
  );
}

function finishStream(state: MockState, stream: MockStream): void {
  if (stream.timer !== null) clearTimeout(stream.timer);
  stream.timer = null;
  state.streams.delete(stream.sessionId);
  const session = state.sessions.get(stream.sessionId);
  const workspace = session ? state.workspaces.get(session.workspaceId) : undefined;
  if (session) session.activeTurnId = undefined;
  if (workspace?.lockedBy === stream.turnId) {
    workspace.lockedBy = undefined;
    emitWorkspace(state, workspace, { type: "lock_changed", locked: false });
  }
}

function startStream(
  state: MockState,
  session: MockSession,
  turnId: string,
  content: ContentBlock[],
): void {
  const workspace = state.workspaces.get(session.workspaceId);
  if (!workspace) throw mockError("Workspace không tồn tại", { code: "not_found" });
  workspace.lockedBy = turnId;
  emitWorkspace(state, workspace, { type: "lock_changed", locked: true, by_turn_id: turnId });

  const queue: SessionUpdate[] = [
    { type: "turn_started", turn_id: turnId, model_ref: session.modelRef },
    { type: "user_message", item_id: `item-${turnId}-user`, content },
    {
      type: "model_call_started",
      call_id: `call-${turnId}-1`,
      provider_id: session.modelRef.provider_id,
      model_id: session.modelRef.model_id,
      protocol: "openai_chat",
    },
  ];

  const reasoning =
    "Tôi cần kiểm tra cấu trúc workspace, sau đó đọc các tệp chính và tổng hợp câu trả lời ngắn gọn.";
  for (const text of chunkText(reasoning, 4)) {
    queue.push({ type: "agent_reasoning_chunk", item_id: `item-${turnId}-reasoning`, text });
  }
  for (const text of chunkText(AGENT_REPLY, 40)) {
    queue.push({ type: "agent_message_chunk", item_id: `item-${turnId}-assistant`, text });
  }
  queue.push(
    {
      type: "tool_call",
      item_id: `item-${turnId}-tool`,
      tool_call_id: `toolcall-${turnId}`,
      tool: "read_file",
      title: "Đọc tệp src/main.ts",
      kind: "read",
      args_preview: '{"path":"src/main.ts"}',
    },
    {
      type: "tool_call_update",
      tool_call_id: `toolcall-${turnId}`,
      status: "completed",
      output_preview: 'import { createServer } from "./app";\nconst server = createServer({ port: 4310 });',
    },
    {
      type: "model_call_finished",
      call_id: `call-${turnId}-1`,
      stop_reason: "end_turn",
      usage: { input_tokens: 1_240, output_tokens: 386, reasoning_tokens: 64, cache_tokens: 0 },
    },
    {
      type: "turn_completed",
      turn_id: turnId,
      state: "completed",
      stop_reason: "end_turn",
    },
  );

  const stream: MockStream = { sessionId: session.sessionId, turnId, queue, timer: null, cancelled: false };
  state.streams.set(session.sessionId, stream);

  const step = (): void => {
    if (stream.cancelled) return;
    const update = stream.queue.shift();
    if (!update) {
      finishStream(state, stream);
      return;
    }
    emitSession(state, session, update);
    if (update.type === "turn_completed") {
      finishStream(state, stream);
      return;
    }
    stream.timer = setTimeout(step, 30);
  };
  stream.timer = setTimeout(step, 0);
}

export function createMockHost(): HostClient {
  const state: MockState = {
    workspaces: new Map(),
    sessions: new Map(),
    streams: new Map(),
    subscribers: new Set(),
    opening: 0,
    turns: 0,
    changesets: 0,
    clock: 1_700_000_000_000,
  };

  const demo = createWorkspace(state, FIXTURE_ROOT);
  createWorkspace(state, SECOND_FIXTURE_ROOT);
  demo.openedMs = Date.now() - 60_000;

  function workspaceById(id: string): MockWorkspace {
    const workspace = state.workspaces.get(id);
    if (!workspace) throw mockError("Workspace không tồn tại", { code: "not_found" });
    return workspace;
  }

  function sessionById(id: string): MockSession {
    const session = state.sessions.get(id);
    if (!session) throw mockError("Phiên không tồn tại", { code: "not_found" });
    return session;
  }

  const handlers: {
    [M in Method]?: (
      params: MethodTypes[M]["params"],
    ) => MethodTypes[M]["result"] | Promise<MethodTypes[M]["result"]>;
  } = {
    "host/status": () => ({
      version: "0.1.0-mock",
      recovery: { phase: "idle", done: 0, total: 0 },
      index: { state: "ready", progress: 100 },
    }),

    "workspace/open": (params) => {
      const normalized = params.path.trim();
      if (normalized.length === 0) throw mockError("Đường dẫn rỗng", { code: "invalid_params" });
      let workspace = [...state.workspaces.values()].find(
        (candidate) => candidate.root.toLowerCase() === normalized.toLowerCase(),
      );
      if (!workspace) workspace = createWorkspace(state, normalized);
      workspace.isOpen = true;
      workspace.openedMs = Date.now() + (state.opening += 1);
      return workspaceSummary(workspace) as MethodTypes["workspace/open"]["result"];
    },

    "workspace/list": () => ({
      workspaces: [...state.workspaces.values()]
        .sort((left, right) => right.openedMs - left.openedMs)
        .map(workspaceSummary),
    }),

    "workspace/close": (params) => {
      workspaceById(params.workspace_id).isOpen = false;
      return {};
    },

    "fs/tree": (params): FsTreeResult => {
      const workspace = workspaceById(params.workspace_id);
      return { entries: treeFor(workspace, params.path, Number(params.depth)) };
    },

    "fs/read": (params) => {
      const workspace = workspaceById(params.workspace_id);
      return readFile(state, workspace, params.path);
    },

    "fs/write": (params) => {
      const workspace = workspaceById(params.workspace_id);
      if (workspace.lockedBy) {
        throw mockError("Workspace đang có lượt agent chạy", {
          code: "workspace_busy",
          turn_id: workspace.lockedBy,
        });
      }
      const current = workspace.files.get(params.path);
      if (!current) throw mockError(`Không tìm thấy tệp ${params.path}`, { code: "not_found" });
      if (current.version.sha256 !== params.base_version.sha256) {
        throw mockError("Tệp đã thay đổi trên đĩa", {
          code: "conflict",
          path: params.path,
          expected: params.base_version,
          actual: current.version,
        });
      }
      const version: VersionToken = {
        sha256: checksum(params.content),
        size: new TextEncoder().encode(params.content).length,
        mtime_ms: (state.clock += 1),
      };
      workspace.files.set(params.path, { content: params.content, version });
      state.changesets += 1;
      const changesetId = `cs-mock-${state.changesets}`;
      setTimeout(() => {
        emitWorkspace(state, workspace, {
          type: "files_changed",
          paths: [params.path],
          source: "user",
        });
      }, 0);
      return { changeset_id: changesetId };
    },

    "session/new": (params) => {
      workspaceById(params.workspace_id);
      const sessionId = `sess-mock-${state.sessions.size + 1}`;
      state.sessions.set(sessionId, {
        sessionId,
        workspaceId: params.workspace_id,
        ...(params.title === undefined ? {} : { title: params.title }),
        modelRef: params.model_ref,
        updatedMs: Date.now(),
        events: [],
        nextSeq: 1,
      });
      return { session_id: sessionId };
    },

    "session/list": (params) => {
      const workspace = workspaceById(params.workspace_id);
      return { sessions: sumWorkspace(state, workspace) };
    },

    "session/load": (params): SessionLoadResult => {
      const session = sessionById(params.session_id);
      const limit = Math.max(1, Number(params.limit));
      const after = Number(params.after_seq ?? 0);
      const remaining = session.events.filter((item) => item.seq > after);
      const items = remaining.slice(0, limit);
      return {
        items,
        ...(remaining.length > limit && items.length > 0
          ? { next_after_seq: items[items.length - 1]?.seq }
          : {}),
      };
    },

    "session/prompt": (params) => {
      const session = sessionById(params.session_id);
      const workspace = workspaceById(session.workspaceId);
      if (workspace.lockedBy) {
        throw mockError("Workspace đang có lượt agent chạy", {
          code: "workspace_busy",
          turn_id: workspace.lockedBy,
        });
      }
      state.turns += 1;
      const turnId = `turn-mock-${state.turns}`;
      session.activeTurnId = turnId;
      startStream(state, session, turnId, params.content);
      return { turn_id: turnId };
    },

    "session/cancel": (params) => {
      const session = sessionById(params.session_id);
      const stream = state.streams.get(session.sessionId);
      const turnId = session.activeTurnId;
      if (stream) {
        stream.cancelled = true;
        if (stream.timer !== null) clearTimeout(stream.timer);
        state.streams.delete(session.sessionId);
      }
      if (turnId) {
        session.activeTurnId = undefined;
        emitSession(state, session, {
          type: "turn_completed",
          turn_id: turnId,
          state: "cancelled",
          stop_reason: "cancelled",
        });
        finishStream(state, {
          sessionId: session.sessionId,
          turnId,
          queue: [],
          timer: null,
          cancelled: true,
        });
      }
      return {};
    },

    "session/set_model": (params) => {
      const session = sessionById(params.session_id);
      session.modelRef = params.model_ref;
      emitSession(state, session, {
        type: "model_changed",
        model_ref: params.model_ref,
        effective: "next_call",
      });
      return {};
    },

    "models/list": () => ({ models: MODELS }),
  };

  const call: HostClient["call"] = async <M extends Method>(
    method: M,
    params: MethodTypes[M]["params"],
  ): Promise<MethodTypes[M]["result"]> => {
    const handler = handlers[method] as
      | ((value: MethodTypes[M]["params"]) => MethodTypes[M]["result"] | Promise<MethodTypes[M]["result"]>)
      | undefined;
    if (!handler) {
      throw mockError(`Mock host chưa hỗ trợ ${method}`, { code: "capability_not_negotiated" }, -32002);
    }
    return handler(params);
  };

  return {
    mode: "mock",
    call,
    subscribe(onUpdate) {
      state.subscribers.add(onUpdate);
      return () => state.subscribers.delete(onUpdate);
    },
    async pickFolder() {
      return FIXTURE_ROOT;
    },
  };
}

export { MOCK_MARKER };
