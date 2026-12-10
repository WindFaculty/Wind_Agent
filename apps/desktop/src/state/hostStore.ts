import { create } from "zustand";
import type {
  HostStatusResult,
  HostUpdate,
  LspLanguage,
  LspStatusNotification,
  McpServerState,
  McpServerView,
  McpStatusNotification,
  MemoryScope,
  Profile,
  RecoveryProgress,
  SessionUpdate,
} from "../generated/protocol";

export type HostPhase = "starting" | "ready" | "disconnected";
export type MemoryUpdatedEvent = Extract<SessionUpdate, { type: "memory_updated" }>;

export interface MemoryBatchInfo {
  batchId: string;
  count: number;
}

export function lspKey(workspaceId: string, language: LspLanguage): string {
  return `${workspaceId}:${language}`;
}

export function memoryBatchKey(scope: MemoryScope, workspaceId?: string): string {
  return scope === "user" ? "user" : `workspace:${workspaceId ?? ""}`;
}

export function mergeMcpServerView(
  server: McpServerView,
  status?: McpStatusNotification,
): McpServerView {
  if (!status || status.server_id !== server.id) return server;
  return {
    ...server,
    state: status.state,
    ask_tools: status.ask_tools,
    read_only_tools: status.read_only_tools,
    ...(status.protocol_version === undefined ? {} : { protocol_version: status.protocol_version }),
    ...(status.tool_count === undefined ? {} : { tool_count: status.tool_count }),
    error: status.error,
  };
}

export interface OllamaPullState {
  model: string;
  completed: number;
  total: number;
  status: string;
}

export interface HostStoreState {
  phase: HostPhase;
  mode?: "tauri" | "mock";
  version?: string;
  profile?: Profile;
  recovery?: RecoveryProgress;
  index?: { state: string; progress: number };
  nextSeq: number;
  catalogRevision: number;
  credentialRevision: number;
  usageRevision: number;
  ollamaPull?: OllamaPullState;
  error?: string;
  mcpServers: McpServerView[];
  mcpStatuses: Record<string, McpStatusNotification>;
  lspStatuses: Record<string, LspStatusNotification>;
  lastLspByWorkspace: Record<string, LspLanguage>;
  lspInstalling: Record<string, boolean>;
  lspDismissed: Record<string, boolean>;
  lspPromptError: Record<string, string | undefined>;
  skillsRevisionByWorkspace: Record<string, number>;
  memoryRevision: number;
  memoryBatches: Record<string, MemoryBatchInfo | undefined>;
  setPhase(phase: HostPhase): void;
  setMode(mode: "tauri" | "mock"): void;
  applyStatus(status: HostStatusResult): void;
  applyUpdate(seq: number, update: HostUpdate): void;
  disconnected(error?: string): void;
  setMcpServers(servers: McpServerView[]): void;
  applyMcpStatus(status: McpStatusNotification): void;
  setMcpRestarting(serverId: string, state: McpServerState): void;
  applyLspStatus(status: LspStatusNotification): void;
  setLspInstalling(language: LspLanguage, installing: boolean): void;
  dismissLspPrompt(workspaceId: string, language: LspLanguage): void;
  setLspPromptError(workspaceId: string, language: LspLanguage, error?: string): void;
  bumpSkillsRevision(workspaceId: string): void;
  applyMemoryUpdated(event: MemoryUpdatedEvent, workspaceId?: string): void;
  clearMemoryBatch(scope: MemoryScope, workspaceId?: string): void;
}

export const useHostStore = create<HostStoreState>()((set) => ({
  phase: "starting",
  nextSeq: 1,
  catalogRevision: 0,
  credentialRevision: 0,
  usageRevision: 0,
  mcpServers: [],
  mcpStatuses: {},
  lspStatuses: {},
  lastLspByWorkspace: {},
  lspInstalling: {},
  lspDismissed: {},
  lspPromptError: {},
  skillsRevisionByWorkspace: {},
  memoryRevision: 0,
  memoryBatches: {},

  setPhase(phase) {
    set({ phase });
  },

  setMode(mode) {
    set({ mode });
  },

  applyStatus(status) {
    set({
      phase: "ready",
      version: status.version,
      profile: status.profile,
      recovery: status.recovery,
      index: { state: status.index.state, progress: status.index.progress },
      error: undefined,
    });
  },

  applyUpdate(seq, update) {
    set((state) => {
      if (seq < state.nextSeq) return {};
      if (update.type === "recovery_progress") {
        return {
          nextSeq: seq + 1,
          recovery: { phase: update.phase, done: update.done, total: update.total },
        };
      }
      if (update.type === "index_rebuild") {
        return {
          nextSeq: seq + 1,
          index: { state: update.state, progress: update.progress },
        };
      }
      if (update.type === "catalog_changed") {
        return { nextSeq: seq + 1, catalogRevision: state.catalogRevision + 1 };
      }
      if (update.type === "credential_changed") {
        return { nextSeq: seq + 1, credentialRevision: state.credentialRevision + 1 };
      }
      if (update.type === "usage_recorded") {
        return { nextSeq: seq + 1, usageRevision: state.usageRevision + 1 };
      }
      if (update.type === "ollama_pull") {
        return {
          nextSeq: seq + 1,
          ollamaPull: {
            model: update.model,
            completed: update.completed,
            total: update.total,
            status: update.status,
          },
        };
      }
      return { nextSeq: seq + 1 };
    });
  },

  disconnected(error) {
    set({ phase: "disconnected", error });
  },

  setMcpServers(servers) {
    set((state) => ({
      mcpServers: servers.map((server) => mergeMcpServerView(server, state.mcpStatuses[server.id])),
    }));
  },

  applyMcpStatus(status) {
    set((state) => {
      const mcpStatuses = { ...state.mcpStatuses, [status.server_id]: status };
      const mcpServers = state.mcpServers.map((server) =>
        server.id === status.server_id ? mergeMcpServerView(server, status) : server,
      );
      return { mcpStatuses, mcpServers };
    });
  },

  setMcpRestarting(serverId, nextState) {
    set((state) => {
      const existing = state.mcpStatuses[serverId];
      const nextNotif: McpStatusNotification = {
        server_id: serverId,
        state: nextState,
        read_only_tools: existing?.read_only_tools ?? 0,
        ask_tools: existing?.ask_tools ?? 0,
      };
      return {
        mcpStatuses: { ...state.mcpStatuses, [serverId]: nextNotif },
        mcpServers: state.mcpServers.map((server) =>
          server.id === serverId
            ? { ...server, state: nextState, error: undefined }
            : server,
        ),
      };
    });
  },

  applyLspStatus(status) {
    set((state) => {
      const key = lspKey(status.workspace_id, status.language);
      const lspStatuses = { ...state.lspStatuses, [key]: status };
      const lastLspByWorkspace = {
        ...state.lastLspByWorkspace,
        [status.workspace_id]: status.language,
      };
      const lspPromptError = { ...state.lspPromptError };
      if (status.state !== "missing" && status.state !== "failed") {
        delete lspPromptError[key];
      }
      return { lspStatuses, lastLspByWorkspace, lspPromptError };
    });
  },

  setLspInstalling(language, installing) {
    set((state) => ({
      lspInstalling: { ...state.lspInstalling, [language]: installing },
    }));
  },

  dismissLspPrompt(workspaceId, language) {
    set((state) => ({
      lspDismissed: { ...state.lspDismissed, [lspKey(workspaceId, language)]: true },
    }));
  },

  setLspPromptError(workspaceId, language, error) {
    set((state) => ({
      lspPromptError: { ...state.lspPromptError, [lspKey(workspaceId, language)]: error },
    }));
  },

  bumpSkillsRevision(workspaceId) {
    set((state) => ({
      skillsRevisionByWorkspace: {
        ...state.skillsRevisionByWorkspace,
        [workspaceId]: (state.skillsRevisionByWorkspace[workspaceId] ?? 0) + 1,
      },
    }));
  },

  applyMemoryUpdated(event, workspaceId) {
    set((state) => {
      const memoryRevision = state.memoryRevision + 1;
      const batchId = event.batch_id;
      if (!batchId) return { memoryRevision };
      const key = memoryBatchKey(event.scope, workspaceId);
      const memoryBatches = { ...state.memoryBatches };
      if (event.action === "undone") {
        if (memoryBatches[key]?.batchId === batchId) {
          delete memoryBatches[key];
        }
      } else {
        const previous = memoryBatches[key];
        memoryBatches[key] =
          previous && previous.batchId === batchId
            ? { batchId, count: previous.count + 1 }
            : { batchId, count: 1 };
      }
      return { memoryRevision, memoryBatches };
    });
  },

  clearMemoryBatch(scope, workspaceId) {
    set((state) => {
      const key = memoryBatchKey(scope, workspaceId);
      if (!state.memoryBatches[key]) return {};
      const memoryBatches = { ...state.memoryBatches };
      delete memoryBatches[key];
      return { memoryBatches };
    });
  },
}));
