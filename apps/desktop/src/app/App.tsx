import { useEffect } from "react";
import { vi } from "../i18n/vi";
import { useHostStore } from "../state/hostStore";
import { startRuntime } from "../state/runtime";
import { useWorkspaceStore } from "../state/workspaceStore";
import { StartScreen } from "./StartScreen";
import { WorkspaceView } from "./WorkspaceView";

export default function App() {
  const phase = useHostStore((state) => state.phase);
  const error = useHostStore((state) => state.error);
  const hasWorkspace = useWorkspaceStore((state) => state.order.length > 0);

  useEffect(() => {
    void startRuntime();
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

  return hasWorkspace ? <WorkspaceView /> : <StartScreen />;
}
