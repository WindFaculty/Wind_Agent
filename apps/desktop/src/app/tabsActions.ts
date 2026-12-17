import { openFile } from "../features/editor/editorActions";
import { editorTabId, useEditorStore } from "../state/editorStore";
import { activeHost, selectSession } from "../state/runtime";
import { useUiStore, type CentreTab } from "../state/uiStore";
import { useWorkspaceStore } from "../state/workspaceStore";

export function activateCentreTab(
  workspaceId: string,
  groupIndex: number,
  tabId: string,
): void {
  const group = useUiStore.getState().groups[groupIndex];
  const tab = group?.tabs.find((candidate) => candidate.id === tabId);
  if (!tab) return;
  useUiStore.getState().activateTab(groupIndex, tabId);
  if (tab.kind === "file" && tab.ref) {
    useEditorStore.getState().setActiveTab(workspaceId, editorTabId(workspaceId, tab.ref));
  }
  if (tab.kind === "session" && tab.ref) {
    void selectSession(workspaceId, tab.ref).catch(() => {});
  }
}

export function closeCentreGroup(workspaceId: string, groupIndex: number): void {
  useUiStore.getState().closeGroup(groupIndex);
  const active = activeTabOf();
  if (active?.kind === "file" && active.ref) {
    useEditorStore.getState().setActiveTab(workspaceId, editorTabId(workspaceId, active.ref));
  }
}

export function closeCentreTab(
  workspaceId: string,
  groupIndex: number,
  tabId: string,
): void {
  const group = useUiStore.getState().groups[groupIndex];
  const tab = group?.tabs.find((candidate) => candidate.id === tabId);
  if (!tab) return;
  if (tab.kind === "file" && tab.ref) {
    useEditorStore.getState().closeTab(editorTabId(workspaceId, tab.ref));
  }
  useUiStore.getState().closeTab(groupIndex, tabId);
  const next = useUiStore
    .getState()
    .groups[groupIndex]?.tabs.find(
      (candidate) => candidate.id === useUiStore.getState().groups[groupIndex]?.activeTabId,
    );
  if (next?.kind === "file" && next.ref) {
    useEditorStore.getState().setActiveTab(workspaceId, editorTabId(workspaceId, next.ref));
  }
  if (next?.kind === "session" && next.ref) {
    useWorkspaceStore.getState().setActiveSession(workspaceId, next.ref);
  }
}

function activeTabOf(): CentreTab | undefined {
  const state = useUiStore.getState();
  const group = state.groups[state.focusedGroup] ?? state.groups[0];
  return group?.tabs.find((tab) => tab.id === group.activeTabId);
}

/** Loads Monaco buffers for restored file tabs and re-applies the active tab. */
export async function restoreWorkspaceTabs(workspaceId: string): Promise<void> {
  const state = useUiStore.getState();
  if (!state.hydrated || state.activeWorkspaceId !== workspaceId) return;
  const paths = new Set<string>();
  for (const group of state.groups) {
    for (const tab of group.tabs) {
      if (tab.kind === "file" && tab.ref) paths.add(tab.ref);
    }
  }
  const editor = useEditorStore.getState();
  for (const path of paths) {
    if (editor.tabs[editorTabId(workspaceId, path)]) continue;
    try {
      await openFile(useEditorStore, activeHost(), workspaceId, path);
    } catch {
      useUiStore.getState().closeFileTab(workspaceId, path);
    }
  }
  const active = activeTabOf();
  if (active?.kind === "file" && active.ref) {
    useEditorStore.getState().setActiveTab(workspaceId, editorTabId(workspaceId, active.ref));
  }
  if (active?.kind === "session" && active.ref) {
    useWorkspaceStore.getState().setActiveSession(workspaceId, active.ref);
    return;
  }
  if (state.lastSessionId) {
    useWorkspaceStore.getState().setActiveSession(workspaceId, state.lastSessionId);
  }
}
