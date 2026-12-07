import type { HostClient } from "../../ipc/host";
import { RpcCallError } from "../../ipc/client";
import {
  editorTabId,
  type EditorStore,
  type EditorTabState,
  isDirtyVersion,
} from "../../state/editorStore";

/** The part of a Monaco text model the save/conflict flow touches. */
export interface TextModelLike {
  getValue(): string;
  getAlternativeVersionId(): number;
  setValue(value: string): void;
}

export async function openFile(
  store: EditorStore,
  host: HostClient,
  workspaceId: string,
  path: string,
): Promise<EditorTabState> {
  const id = editorTabId(workspaceId, path);
  const existing = store.getState().tabs[id];
  if (existing) {
    store.getState().setActiveTab(workspaceId, id);
    return existing;
  }
  const read = await host.call("fs/read", { workspace_id: workspaceId, path });
  const tab: EditorTabState = {
    id,
    workspaceId,
    path,
    content: read.content,
    version: read.version,
    savedVersionId: null,
    dirty: false,
    loading: false,
    externalChange: false,
    conflict: null,
  };
  store.getState().openTab(tab);
  return tab;
}

export function updateDirty(tab: EditorTabState, model: TextModelLike | null): boolean {
  if (!model || tab.savedVersionId === null) return false;
  return isDirtyVersion(model.getAlternativeVersionId(), tab.savedVersionId);
}

export async function saveTab(
  store: EditorStore,
  host: HostClient,
  tabId: string,
  model: TextModelLike | null,
): Promise<void> {
  const tab = store.getState().tabs[tabId];
  if (!tab || !model) return;
  store.getState().setError(tabId, undefined);
  try {
    await host.call("fs/write", {
      workspace_id: tab.workspaceId,
      path: tab.path,
      content: model.getValue(),
      base_version: tab.version,
    });
    const read = await host.call("fs/read", {
      workspace_id: tab.workspaceId,
      path: tab.path,
    });
    store.getState().markSaved(tabId, read.version, model.getAlternativeVersionId());
  } catch (error) {
    if (error instanceof RpcCallError && error.data?.code === "conflict") {
      const data = error.data;
      if (data.code === "conflict") {
        store.getState().setConflict(tabId, {
          expected: data.expected,
          actual: data.actual,
        });
      }
      return;
    }
    store.getState().setError(tabId, error instanceof Error ? error.message : String(error));
  }
}

export async function reloadTab(
  store: EditorStore,
  host: HostClient,
  tabId: string,
  model: TextModelLike | null,
): Promise<void> {
  const tab = store.getState().tabs[tabId];
  if (!tab) return;
  try {
    const read = await host.call("fs/read", {
      workspace_id: tab.workspaceId,
      path: tab.path,
    });
    model?.setValue(read.content);
    store
      .getState()
      .markReloaded(
        tabId,
        read.content,
        read.version,
        model?.getAlternativeVersionId() ?? tab.savedVersionId ?? 0,
      );
  } catch (error) {
    store.getState().setError(tabId, error instanceof Error ? error.message : String(error));
  }
}

export async function compareTab(
  store: EditorStore,
  host: HostClient,
  tabId: string,
): Promise<void> {
  const tab = store.getState().tabs[tabId];
  if (!tab) return;
  try {
    const read = await host.call("fs/read", {
      workspace_id: tab.workspaceId,
      path: tab.path,
    });
    store.getState().setCompare({ tabId, diskContent: read.content });
  } catch (error) {
    store.getState().setError(tabId, error instanceof Error ? error.message : String(error));
  }
}
