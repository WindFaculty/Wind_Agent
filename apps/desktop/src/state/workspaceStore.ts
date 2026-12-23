import { create } from "zustand";
import type {
  ChangeSource,
  GraphSemanticState,
  GraphState,
  FsTreeEntry,
  SessionSummary,
  StorageMode,
  WorkspaceUpdate,
  WorkspaceSummary,
  WriteGrant,
} from "../generated/protocol";

export interface WorkspaceEntry {
  workspaceId: string;
  name: string;
  root: string;
  storageMode: StorageMode;
  writeGrant?: WriteGrant;
  locked: boolean;
  lockTurnId?: string;
  tree: Record<string, FsTreeEntry[]>;
  treeLoading: Record<string, boolean>;
  treeError: Record<string, string | undefined>;
  expanded: Record<string, boolean>;
  sessions: SessionSummary[];
  sessionsLoading: boolean;
  sessionsError?: string;
  nextSeq: number;
  revision: number;
}

export interface ExternalChange {
  workspaceId: string;
  paths: string[];
  token: number;
}

export interface FilesChanged {
  workspaceId: string;
  paths: string[];
  source: ChangeSource;
  token: number;
}

export interface ReviewChanged {
  workspaceId: string;
  changesetId: string;
  token: number;
}

export interface CodegraphChanged {
  workspaceId: string;
  snapshot: number;
  state: GraphState;
  semantic: GraphSemanticState;
  changedFiles: string[];
  token: number;
}

export interface WorkspaceStoreState {
  workspaces: Record<string, WorkspaceEntry>;
  order: string[];
  recent: WorkspaceSummary[];
  activeWorkspaceId?: string;
  activeSessionByWorkspace: Record<string, string | undefined>;
  lastExternal?: ExternalChange;
  lastFilesChanged?: FilesChanged;
  lastReviewChanged?: ReviewChanged;
  lastCodegraph?: CodegraphChanged;
  externalToken: number;
  filesToken: number;
  reviewToken: number;

  setRecent(workspaces: WorkspaceSummary[]): void;
  upsert(workspace: WorkspaceSummary): void;
  removeOpen(workspaceId: string): void;
  setActive(workspaceId: string): void;
  setActiveSession(workspaceId: string, sessionId: string | undefined): void;
  setTree(workspaceId: string, path: string, entries: FsTreeEntry[]): void;
  setTreeLoading(workspaceId: string, path: string, loading: boolean): void;
  setTreeError(workspaceId: string, path: string, error?: string): void;
  setExpanded(workspaceId: string, path: string, expanded: boolean): void;
  setSessions(workspaceId: string, sessions: SessionSummary[]): void;
  setSessionsLoading(workspaceId: string, loading: boolean): void;
  setSessionsError(workspaceId: string, error?: string): void;
  upsertSession(workspaceId: string, session: SessionSummary): void;
  renameSession(workspaceId: string, sessionId: string, title: string): void;
  removeSession(workspaceId: string, sessionId: string): void;
  setStorageMode(workspaceId: string, mode: StorageMode): void;
  setWriteGrant(workspaceId: string, grant: WriteGrant): void;
  applyUpdate(workspaceId: string, seq: number, update: WorkspaceUpdate): void;
}

function toEntry(workspace: WorkspaceSummary): WorkspaceEntry {
  return {
    workspaceId: workspace.workspace_id,
    name: workspace.name,
    root: workspace.root,
    storageMode: workspace.storage_mode,
    ...(workspace.write_grant === undefined ? {} : { writeGrant: workspace.write_grant }),
    locked: false,
    tree: {},
    treeLoading: {},
    treeError: {},
    expanded: { "": true },
    sessions: [],
    sessionsLoading: false,
    nextSeq: 1,
    revision: 0,
  };
}

function summaryOf(entry: WorkspaceEntry, isOpen: boolean): WorkspaceSummary {
  return {
    workspace_id: entry.workspaceId,
    name: entry.name,
    root: entry.root,
    storage_mode: entry.storageMode,
    is_open: isOpen,
    ...(entry.writeGrant === undefined ? {} : { write_grant: entry.writeGrant }),
  };
}

export const useWorkspaceStore = create<WorkspaceStoreState>()((set, get) => ({
  workspaces: {},
  order: [],
  recent: [],
  activeSessionByWorkspace: {},
  externalToken: 0,
  filesToken: 0,
  reviewToken: 0,

  setRecent(workspaces) {
    set((state) => {
      const workspacesCopy = { ...state.workspaces };
      for (const workspace of workspaces) {
        if (workspace.is_open && !workspacesCopy[workspace.workspace_id]) {
          workspacesCopy[workspace.workspace_id] = toEntry(workspace);
        } else if (workspace.is_open && workspacesCopy[workspace.workspace_id] && workspace.write_grant !== undefined) {
          workspacesCopy[workspace.workspace_id] = {
            ...workspacesCopy[workspace.workspace_id]!,
            writeGrant: workspace.write_grant,
          };
        }
      }
      const openOrder = workspaces
        .filter((workspace) => workspace.is_open)
        .map((workspace) => workspace.workspace_id);
      return {
        recent: workspaces.map((workspace) => ({ ...workspace })),
        workspaces: workspacesCopy,
        order: [...new Set([...state.order, ...openOrder])],
        activeWorkspaceId:
          state.activeWorkspaceId ??
          openOrder[0] ??
          (workspaces.length > 0 ? workspaces[0]?.workspace_id : undefined),
      };
    });
  },

  upsert(workspace) {
    set((state) => {
      const existing = state.workspaces[workspace.workspace_id];
      const entry: WorkspaceEntry = existing
        ? {
            ...existing,
            name: workspace.name,
            root: workspace.root,
            storageMode: workspace.storage_mode,
            ...(workspace.write_grant === undefined ? {} : { writeGrant: workspace.write_grant }),
          }
        : toEntry(workspace);
      const recent = state.recent.filter(
        (candidate) => candidate.workspace_id !== workspace.workspace_id,
      );
      return {
        workspaces: { ...state.workspaces, [workspace.workspace_id]: entry },
        order: state.order.includes(workspace.workspace_id)
          ? state.order
          : [...state.order, workspace.workspace_id],
        recent: [{ ...workspace, is_open: true }, ...recent],
        activeWorkspaceId: workspace.workspace_id,
      };
    });
  },

  removeOpen(workspaceId) {
    set((state) => {
      const workspaces = { ...state.workspaces };
      const entry = workspaces[workspaceId];
      delete workspaces[workspaceId];
      const order = state.order.filter((id) => id !== workspaceId);
      const activeSessionByWorkspace = { ...state.activeSessionByWorkspace };
      delete activeSessionByWorkspace[workspaceId];
      return {
        workspaces,
        order,
        activeSessionByWorkspace,
        activeWorkspaceId:
          state.activeWorkspaceId === workspaceId ? order[0] : state.activeWorkspaceId,
        recent: entry
          ? state.recent.map((item) =>
              item.workspace_id === workspaceId ? summaryOf(entry, false) : item,
            )
          : state.recent,
      };
    });
  },

  setActive(workspaceId) {
    set({ activeWorkspaceId: workspaceId });
  },

  setActiveSession(workspaceId, sessionId) {
    set((state) => ({
      activeSessionByWorkspace: { ...state.activeSessionByWorkspace, [workspaceId]: sessionId },
    }));
  },

  setTree(workspaceId, path, entries) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      if (!workspace) return {};
      return {
        workspaces: {
          ...state.workspaces,
          [workspaceId]: {
            ...workspace,
            tree: { ...workspace.tree, [path]: entries },
            treeLoading: { ...workspace.treeLoading, [path]: false },
            treeError: { ...workspace.treeError, [path]: undefined },
          },
        },
      };
    });
  },

  setTreeLoading(workspaceId, path, loading) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      if (!workspace) return {};
      return {
        workspaces: {
          ...state.workspaces,
          [workspaceId]: {
            ...workspace,
            treeLoading: { ...workspace.treeLoading, [path]: loading },
          },
        },
      };
    });
  },

  setTreeError(workspaceId, path, error) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      if (!workspace) return {};
      return {
        workspaces: {
          ...state.workspaces,
          [workspaceId]: {
            ...workspace,
            treeError: { ...workspace.treeError, [path]: error },
            treeLoading: { ...workspace.treeLoading, [path]: false },
          },
        },
      };
    });
  },

  setExpanded(workspaceId, path, expanded) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      if (!workspace) return {};
      return {
        workspaces: {
          ...state.workspaces,
          [workspaceId]: {
            ...workspace,
            expanded: { ...workspace.expanded, [path]: expanded },
          },
        },
      };
    });
  },

  setSessions(workspaceId, sessions) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      if (!workspace) return {};
      return {
        workspaces: {
          ...state.workspaces,
          [workspaceId]: {
            ...workspace,
            sessions,
            sessionsLoading: false,
            sessionsError: undefined,
          },
        },
      };
    });
  },

  setSessionsLoading(workspaceId, loading) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      if (!workspace) return {};
      return {
        workspaces: {
          ...state.workspaces,
          [workspaceId]: {
            ...workspace,
            sessionsLoading: loading,
            ...(loading ? { sessionsError: undefined } : {}),
          },
        },
      };
    });
  },

  setSessionsError(workspaceId, error) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      if (!workspace) return {};
      return {
        workspaces: {
          ...state.workspaces,
          [workspaceId]: {
            ...workspace,
            sessionsLoading: false,
            sessionsError: error,
          },
        },
      };
    });
  },

  upsertSession(workspaceId, session) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      if (!workspace) return {};
      const sessions = workspace.sessions.filter(
        (candidate) => candidate.session_id !== session.session_id,
      );
      return {
        workspaces: {
          ...state.workspaces,
          [workspaceId]: { ...workspace, sessions: [session, ...sessions] },
        },
      };
    });
  },

  renameSession(workspaceId, sessionId, title) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      if (!workspace) return {};
      return {
        workspaces: {
          ...state.workspaces,
          [workspaceId]: {
            ...workspace,
            sessions: workspace.sessions.map((session) =>
              session.session_id === sessionId ? { ...session, title } : session,
            ),
          },
        },
      };
    });
  },

  removeSession(workspaceId, sessionId) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      if (!workspace) return {};
      const activeSessionByWorkspace = { ...state.activeSessionByWorkspace };
      if (activeSessionByWorkspace[workspaceId] === sessionId) {
        activeSessionByWorkspace[workspaceId] = undefined;
      }
      return {
        workspaces: {
          ...state.workspaces,
          [workspaceId]: {
            ...workspace,
            sessions: workspace.sessions.filter((session) => session.session_id !== sessionId),
          },
        },
        activeSessionByWorkspace,
      };
    });
  },

  setStorageMode(workspaceId, mode) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      if (!workspace || workspace.storageMode === mode) return {};
      return {
        workspaces: {
          ...state.workspaces,
          [workspaceId]: { ...workspace, storageMode: mode },
        },
        recent: state.recent.map((item) =>
          item.workspace_id === workspaceId ? { ...item, storage_mode: mode } : item,
        ),
      };
    });
  },

  setWriteGrant(workspaceId, grant) {
    set((state) => {
      const workspace = state.workspaces[workspaceId];
      return {
        ...(workspace
          ? {
              workspaces: {
                ...state.workspaces,
                [workspaceId]: { ...workspace, writeGrant: grant },
              },
            }
          : {}),
        recent: state.recent.map((item) =>
          item.workspace_id === workspaceId ? { ...item, write_grant: grant } : item,
        ),
      };
    });
  },

  applyUpdate(workspaceId, seq, update) {
    const workspace = get().workspaces[workspaceId];
    if (!workspace || seq < workspace.nextSeq) return;
    set((state) => {
      const current = state.workspaces[workspaceId];
      if (!current) return {};
      const next: WorkspaceEntry = {
        ...current,
        nextSeq: seq + 1,
        revision: current.revision + 1,
      };
      if (update.type === "lock_changed") {
        next.locked = update.locked;
        next.lockTurnId = update.by_turn_id;
      }
      let lastExternal = state.lastExternal;
      if (update.type === "external_change_detected") {
        lastExternal = {
          workspaceId,
          paths: update.paths,
          token: state.externalToken + 1,
        };
      }
      let lastFilesChanged = state.lastFilesChanged;
      if (update.type === "files_changed") {
        lastFilesChanged = {
          workspaceId,
          paths: update.paths,
          source: update.source,
          token: state.filesToken + 1,
        };
      }
      let lastReviewChanged = state.lastReviewChanged;
      if (update.type === "review_changed") {
        lastReviewChanged = {
          workspaceId,
          changesetId: update.changeset_id,
          token: state.reviewToken + 1,
        };
      }
      let lastCodegraph = state.lastCodegraph;
      if (update.type === "codegraph_changed") {
        lastCodegraph = {
          workspaceId,
          snapshot: update.snapshot,
          state: update.state,
          semantic: update.semantic,
          changedFiles: update.changed_files,
          token: (state.lastCodegraph?.token ?? 0) + 1,
        };
      }
      return {
        workspaces: { ...state.workspaces, [workspaceId]: next },
        lastCodegraph,
        lastExternal,
        externalToken: lastExternal ? lastExternal.token : state.externalToken,
        lastFilesChanged,
        filesToken: lastFilesChanged ? lastFilesChanged.token : state.filesToken,
        lastReviewChanged,
        reviewToken: lastReviewChanged ? lastReviewChanged.token : state.reviewToken,
      };
    });
  },
}));
