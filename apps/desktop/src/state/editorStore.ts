import { create } from "zustand";
import type { VersionToken } from "../generated/protocol";

export interface EditorTabState {
  id: string;
  workspaceId: string;
  path: string;
  content: string;
  version: VersionToken;
  savedVersionId: number | null;
  dirty: boolean;
  loading: boolean;
  externalChange: boolean;
  conflict: { expected: VersionToken; actual: VersionToken } | null;
  error?: string;
}

export interface EditorSelection {
  workspaceId: string;
  path: string;
  startLine: number;
  endLine: number;
}

export interface CompareState {
  tabId: string;
  diskContent: string;
}

export interface EditorStoreState {
  tabs: Record<string, EditorTabState>;
  order: string[];
  activeByWorkspace: Record<string, string | undefined>;
  compare: CompareState | null;
  selection: EditorSelection | null;
  openTab(tab: EditorTabState): void;
  setActiveTab(workspaceId: string, tabId: string): void;
  setDirty(tabId: string, dirty: boolean): void;
  markSaved(tabId: string, version: VersionToken, alternativeVersionId: number): void;
  markReloaded(tabId: string, content: string, version: VersionToken, alternativeVersionId: number): void;
  setLoadedVersion(tabId: string, alternativeVersionId: number): void;
  setConflict(tabId: string, conflict: { expected: VersionToken; actual: VersionToken }): void;
  setError(tabId: string, error?: string): void;
  setExternalChange(tabId: string, externalChange: boolean): void;
  setCompare(compare: CompareState | null): void;
  setSelection(selection: EditorSelection | null): void;
  closeTab(tabId: string): void;
}

export function editorTabId(workspaceId: string, path: string): string {
  return `${workspaceId}:${path}`;
}

export function isDirtyVersion(alternativeVersionId: number, savedVersionId: number | null): boolean {
  return savedVersionId !== null && alternativeVersionId !== savedVersionId;
}

export function createEditorStore() {
  return create<EditorStoreState>()((set) => ({
    tabs: {},
    order: [],
    activeByWorkspace: {},
    compare: null,
    selection: null,

    openTab(tab) {
      set((state) => ({
        tabs: { ...state.tabs, [tab.id]: tab },
        order: state.order.includes(tab.id) ? state.order : [...state.order, tab.id],
        activeByWorkspace: { ...state.activeByWorkspace, [tab.workspaceId]: tab.id },
      }));
    },

    setActiveTab(workspaceId, tabId) {
      set((state) => ({
        activeByWorkspace: { ...state.activeByWorkspace, [workspaceId]: tabId },
      }));
    },

    setDirty(tabId, dirty) {
      set((state) => {
        const tab = state.tabs[tabId];
        if (!tab || tab.dirty === dirty) return {};
        return { tabs: { ...state.tabs, [tabId]: { ...tab, dirty } } };
      });
    },

    markSaved(tabId, version, alternativeVersionId) {
      set((state) => {
        const tab = state.tabs[tabId];
        if (!tab) return {};
        return {
          tabs: {
            ...state.tabs,
            [tabId]: {
              ...tab,
              version,
              savedVersionId: alternativeVersionId,
              dirty: false,
              conflict: null,
              externalChange: false,
              error: undefined,
            },
          },
        };
      });
    },

    markReloaded(tabId, content, version, alternativeVersionId) {
      set((state) => {
        const tab = state.tabs[tabId];
        if (!tab) return {};
        return {
          tabs: {
            ...state.tabs,
            [tabId]: {
              ...tab,
              content,
              version,
              savedVersionId: alternativeVersionId,
              dirty: false,
              conflict: null,
              externalChange: false,
              error: undefined,
            },
          },
        };
      });
    },

    setLoadedVersion(tabId, alternativeVersionId) {
      set((state) => {
        const tab = state.tabs[tabId];
        if (!tab) return {};
        return {
          tabs: {
            ...state.tabs,
            [tabId]: { ...tab, savedVersionId: alternativeVersionId, dirty: false },
          },
        };
      });
    },

    setConflict(tabId, conflict) {
      set((state) => {
        const tab = state.tabs[tabId];
        if (!tab) return {};
        return {
          tabs: { ...state.tabs, [tabId]: { ...tab, conflict, externalChange: true } },
        };
      });
    },

    setError(tabId, error) {
      set((state) => {
        const tab = state.tabs[tabId];
        if (!tab) return {};
        return { tabs: { ...state.tabs, [tabId]: { ...tab, error } } };
      });
    },

    setExternalChange(tabId, externalChange) {
      set((state) => {
        const tab = state.tabs[tabId];
        if (!tab) return {};
        return { tabs: { ...state.tabs, [tabId]: { ...tab, externalChange } } };
      });
    },

    setCompare(compare) {
      set({ compare });
    },

    setSelection(selection) {
      set({ selection });
    },

    closeTab(tabId) {
      set((state) => {
        const tab = state.tabs[tabId];
        if (!tab) return {};
        const tabs = { ...state.tabs };
        delete tabs[tabId];
        const order = state.order.filter((id) => id !== tabId);
        return {
          tabs,
          order,
          activeByWorkspace: {
            ...state.activeByWorkspace,
            [tab.workspaceId]:
              state.activeByWorkspace[tab.workspaceId] === tabId
                ? order.filter((id) => tabs[id]?.workspaceId === tab.workspaceId).at(-1)
                : state.activeByWorkspace[tab.workspaceId],
          },
          compare: state.compare?.tabId === tabId ? null : state.compare,
        };
      });
    },
  }));
}

export const useEditorStore = createEditorStore();
export type EditorStore = ReturnType<typeof createEditorStore>;
