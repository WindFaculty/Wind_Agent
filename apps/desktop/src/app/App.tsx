import { useEffect } from "react";
import { listen } from "@tauri-apps/api/event";
import { vi } from "../i18n/vi";
import { ManagerView } from "../features/manager/ManagerView";
import { useHostStore } from "../state/hostStore";
import { useManagerStore } from "../state/managerStore";
import { activeHost, startRuntime } from "../state/runtime";
import { useUiStore } from "../state/uiStore";
import { useWorkspaceStore } from "../state/workspaceStore";
import { ActivityBar } from "./ActivityBar";
import { AppShell } from "./AppShell";
import { StartScreen } from "./StartScreen";

export default function App() {
  const phase = useHostStore((state) => state.phase);
  const error = useHostStore((state) => state.error);
  const hasWorkspace = useWorkspaceStore((state) => state.order.length > 0);
  const showManager = useUiStore((state) => state.activity === "manager" && state.sideVisible);

  useEffect(() => {
    void startRuntime();
  }, []);

  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<unknown>("windagent://open-manager", ({ payload }) => {
      if (!disposed && useManagerStore.getState().navigate(payload)) {
        useUiStore.getState().showActivity("manager");
      }
    }, { target: "main" }).then((unsubscribe) => {
      if (disposed) unsubscribe();
      else unlisten = unsubscribe;
    }).catch(() => {});
    return () => { disposed = true; unlisten?.(); };
  }, []);

  if (phase === "starting") {
    return <p className="empty-state app-loading">{vi.app.starting}</p>;
  }

  if (phase === "disconnected") {
    return (
      <main className="start-screen">
        <div className="start-card">
          <h1>{vi.app.title}</h1>
          <p className="error-text">{vi.app.unavailable}</p>
          {error ? <p className="muted">{error}</p> : null}
          <button type="button" className="primary" onClick={() => void startRuntime()}>
            {vi.app.retry}
          </button>
        </div>
      </main>
    );
  }

  return hasWorkspace ? <AppShell /> : (
    <div className="shell-main manager-start">
      <ActivityBar />
      {showManager ? <aside className="side-content" aria-label={vi.manager.title}>
        <h2 className="side-title">{vi.manager.title}</h2>
        <ManagerView host={activeHost()} />
      </aside> : null}
      <StartScreen />
    </div>
  );
}
