import { useCallback, useEffect, useRef } from "react";
import type { editor as MonacoEditor, IDisposable } from "monaco-editor/editor";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useEditorStore } from "../../state/editorStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { applyFileContentToModel } from "./applyChangeSet";
import { compareTab, reloadTab, saveTab, updateDirty } from "./editorActions";
import { languageForPath, modelUri, monaco } from "./monaco";

const AGENT_SOURCES = new Set(["agent", "subagent", "external_agent", "revert"]);

function hostOrNull() {
  try {
    return activeHost();
  } catch {
    return null;
  }
}

export function EditorPane({ workspaceId }: { workspaceId: string }) {
  const tabs = useEditorStore((state) => state.tabs);
  const order = useEditorStore((state) => state.order);
  const activeTabId = useEditorStore((state) => state.activeByWorkspace[workspaceId]);
  const compare = useEditorStore((state) => state.compare);
  const locked = useWorkspaceStore((state) => state.workspaces[workspaceId]?.locked ?? false);
  const external = useWorkspaceStore((state) => state.lastExternal);
  const filesChanged = useWorkspaceStore((state) => state.lastFilesChanged);

  const hostRef = useRef<HTMLDivElement>(null);
  const diffHostRef = useRef<HTMLDivElement>(null);
  const editorRef = useRef<MonacoEditor.IStandaloneCodeEditor | null>(null);
  const diffRef = useRef<MonacoEditor.IStandaloneDiffEditor | null>(null);
  const modelsRef = useRef(new Map<string, MonacoEditor.ITextModel>());
  const listenersRef = useRef(new Map<string, IDisposable>());
  const currentTabRef = useRef<string | undefined>(undefined);
  const saveRef = useRef<() => void>(() => {});

  const closeModel = useCallback((tabId: string) => {
    listenersRef.current.get(tabId)?.dispose();
    listenersRef.current.delete(tabId);
    const model = modelsRef.current.get(tabId);
    modelsRef.current.delete(tabId);
    model?.dispose();
  }, []);

  const saveCurrent = useCallback(() => {
    const tabId = currentTabRef.current;
    const model = tabId ? modelsRef.current.get(tabId) : undefined;
    const tab = tabId ? useEditorStore.getState().tabs[tabId] : undefined;
    const host = hostOrNull();
    if (!tabId || !model || !host || !tab) return;
    if (useWorkspaceStore.getState().workspaces[tab.workspaceId]?.locked) return;
    void saveTab(useEditorStore, host, tabId, model);
  }, []);
  saveRef.current = saveCurrent;

  useEffect(() => {
    if (!hostRef.current) return;
    const editor = monaco.editor.create(hostRef.current, {
      automaticLayout: true,
      minimap: { enabled: false },
      fontSize: 13,
      scrollBeyondLastLine: false,
      readOnly: locked,
    });
    editorRef.current = editor;
    const saveAction = editor.addAction({
      id: "windagent.save",
      label: vi.editor.save,
      keybindings: [monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS],
      run: () => saveRef.current(),
    });
    const cursorListener = editor.onDidChangeCursorSelection((event) => {
      const tabId = currentTabRef.current;
      const tab = tabId ? useEditorStore.getState().tabs[tabId] : undefined;
      if (!tab) return;
      useEditorStore.getState().setSelection({
        workspaceId: tab.workspaceId,
        path: tab.path,
        startLine: event.selection.startLineNumber,
        endLine: event.selection.endLineNumber,
      });
    });
    return () => {
      cursorListener.dispose();
      saveAction.dispose();
      const current = editor.getModel();
      editor.dispose();
      current?.dispose();
      editorRef.current = null;
    };
  }, []);

  useEffect(() => {
    editorRef.current?.updateOptions({ readOnly: locked });
  }, [locked]);

  useEffect(() => {
    const editor = editorRef.current;
    if (!editor) return;
    const tab = activeTabId ? useEditorStore.getState().tabs[activeTabId] : undefined;
    if (!activeTabId || !tab) {
      currentTabRef.current = undefined;
      editor.setModel(null);
      return;
    }
    let model = modelsRef.current.get(activeTabId);
    if (!model || model.isDisposed()) {
      const uri = modelUri(tab.workspaceId, tab.path);
      model =
        monaco.editor.getModel(uri) ??
        monaco.editor.createModel(tab.content, languageForPath(tab.path), uri);
      modelsRef.current.set(activeTabId, model);
      if (tab.savedVersionId === null) {
        useEditorStore.getState().setLoadedVersion(activeTabId, model.getAlternativeVersionId());
      }
      const listener = model.onDidChangeContent(() => {
        const current = useEditorStore.getState().tabs[activeTabId];
        if (!current || !model) return;
        useEditorStore.getState().setDirty(activeTabId, updateDirty(current, model));
      });
      listenersRef.current.set(activeTabId, listener);
    }
    currentTabRef.current = activeTabId;
    editor.setModel(model);
    editor.updateOptions({ readOnly: locked });
  }, [activeTabId, locked]);

  useEffect(() => {
    if (!external || external.workspaceId !== workspaceId) return;
    const changed = new Set(external.paths);
    const host = hostOrNull();
    if (!host) return;
    const state = useEditorStore.getState();
    for (const tab of Object.values(state.tabs)) {
      if (tab.workspaceId !== workspaceId || !changed.has(tab.path)) continue;
      if (tab.dirty) {
        state.setExternalChange(tab.id, true);
      } else {
        const model = modelsRef.current.get(tab.id) ?? null;
        void reloadTab(useEditorStore, host, tab.id, model);
      }
    }
  }, [external?.token, workspaceId]);

  useEffect(() => {
    if (!filesChanged || filesChanged.workspaceId !== workspaceId) return;
    if (!AGENT_SOURCES.has(filesChanged.source)) return;
    const host = hostOrNull();
    if (!host) return;
    const changed = new Set(filesChanged.paths);
    const state = useEditorStore.getState();
    for (const tab of Object.values(state.tabs)) {
      if (tab.workspaceId !== workspaceId || !changed.has(tab.path)) continue;
      const model = modelsRef.current.get(tab.id);
      if (!model || model.isDisposed()) continue;
      if (tab.dirty) {
        // Keep the user's buffer; reload/compare stay available.
        state.setExternalChange(tab.id, true);
        continue;
      }
      void (async () => {
        try {
          const read = await host.call("fs/read", {
            workspace_id: workspaceId,
            path: tab.path,
          });
          if (model.isDisposed()) return;
          applyFileContentToModel(model, read.content);
          useEditorStore
            .getState()
            .markReloaded(tab.id, read.content, read.version, model.getAlternativeVersionId());
        } catch {
          useEditorStore.getState().setExternalChange(tab.id, true);
        }
      })();
    }
  }, [filesChanged?.token, workspaceId]);

  const visibleTabs = order
    .map((tabId) => tabs[tabId])
    .filter((tab) => tab?.workspaceId === workspaceId);
  const activeTab = activeTabId ? tabs[activeTabId] : undefined;
  const activeCompare = compare && tabs[compare.tabId]?.workspaceId === workspaceId ? compare : null;

  useEffect(() => {
    if (!activeCompare || !diffHostRef.current) return;
    const tab = useEditorStore.getState().tabs[activeCompare.tabId];
    const modified = modelsRef.current.get(activeCompare.tabId);
    if (!tab || !modified) return;
    const originalUri = monaco.Uri.from({
      scheme: "wa-disk",
      authority: tab.workspaceId,
      path: `/${tab.path}`,
    });
    const existing = monaco.editor.getModel(originalUri);
    existing?.dispose();
    const original = monaco.editor.createModel(
      activeCompare.diskContent,
      languageForPath(tab.path),
      originalUri,
    );
    const diff = monaco.editor.createDiffEditor(diffHostRef.current, {
      automaticLayout: true,
      readOnly: true,
      renderSideBySide: true,
    });
    diff.setModel({ original, modified });
    diffRef.current = diff;
    return () => {
      diff.dispose();
      original.dispose();
      diffRef.current = null;
    };
  }, [activeCompare?.tabId, activeCompare?.diskContent]);

  function closeTab(tabId: string) {
    closeModel(tabId);
    useEditorStore.getState().closeTab(tabId);
  }

  function reloadActive() {
    const tabId = currentTabRef.current;
    const host = hostOrNull();
    const model = tabId ? modelsRef.current.get(tabId) : null;
    if (tabId && host) void reloadTab(useEditorStore, host, tabId, model ?? null);
  }

  function compareActive() {
    const tabId = currentTabRef.current;
    const host = hostOrNull();
    if (tabId && host) void compareTab(useEditorStore, host, tabId);
  }

  return (
    <section className="editor-pane" aria-label={vi.editor.ariaLabel} data-testid="editor-pane">
      <div className="editor-tabs" role="tablist">
        {visibleTabs.map((tab) =>
          tab ? (
            <div
              key={tab.id}
              className={`editor-tab${tab.id === activeTabId ? " is-active" : ""}`}
            >
              <button
                type="button"
                role="tab"
                aria-selected={tab.id === activeTabId}
                className="editor-tab-label"
                onClick={() => useEditorStore.getState().setActiveTab(workspaceId, tab.id)}
              >
                {tab.path.split("/").pop()}
                {tab.dirty ? (
                  <span className="dirty-dot" title={vi.editor.unsaved} aria-hidden="true" />
                ) : null}
              </button>
              <button
                type="button"
                className="tab-close"
                aria-label={`${vi.common.close} ${tab.path}`}
                onClick={() => closeTab(tab.id)}
              >
                ×
              </button>
            </div>
          ) : null,
        )}
        <button
          type="button"
          className="ghost"
          data-testid="editor-save"
          onClick={saveCurrent}
          disabled={locked || !activeTab}
        >
          {vi.editor.save}
        </button>
      </div>

      {!activeTab ? (
        <p className="empty-state">{vi.editor.empty}</p>
      ) : (
        <>
          {locked ? (
            <div className="banner banner-warn" role="status" data-testid="editor-locked">
              {vi.editor.lockedBanner}
            </div>
          ) : null}
          {activeTab.externalChange && !activeTab.conflict ? (
            <div className={`banner${activeTab.dirty ? " banner-warn" : ""}`}>
              {activeTab.dirty ? vi.editor.agentChangeBanner : vi.editor.externalBanner}
              <button type="button" onClick={reloadActive}>
                {vi.editor.reload}
              </button>
              {activeTab.dirty ? (
                <button type="button" onClick={compareActive}>
                  {vi.editor.compare}
                </button>
              ) : null}
            </div>
          ) : null}
          {activeTab.conflict ? (
            <div className="banner banner-warn" role="alert" data-testid="editor-conflict">
              {vi.editor.conflictBanner}
              <button type="button" onClick={reloadActive}>
                {vi.editor.reload}
              </button>
              <button type="button" onClick={compareActive}>
                {vi.editor.compare}
              </button>
            </div>
          ) : null}
          {activeTab.error ? <div className="banner banner-error">{activeTab.error}</div> : null}
        </>
      )}

      <div
        className={`editor-host${!activeTab || activeCompare ? " is-hidden" : ""}`}
        data-testid="editor-host"
        ref={hostRef}
      />
      {activeCompare ? (
        <div className="compare-wrap">
          <div className="banner">
            {vi.editor.compareTitle}
            <button type="button" onClick={() => useEditorStore.getState().setCompare(null)}>
              {vi.editor.closeCompare}
            </button>
          </div>
          <div className="compare-host" ref={diffHostRef} />
        </div>
      ) : null}
    </section>
  );
}
