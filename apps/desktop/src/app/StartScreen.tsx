import { useState } from "react";
import { vi } from "../i18n/vi";
import { activeHost, openWorkspace } from "../state/runtime";
import { useWorkspaceStore } from "../state/workspaceStore";
import { WindMark } from "./Welcome";

export function StartScreen() {
  const recent = useWorkspaceStore((state) => state.recent);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function open(path: string) {
    setBusy(true);
    setError(null);
    try {
      await openWorkspace(path);
    } catch {
      setError(vi.start.openFailed);
    } finally {
      setBusy(false);
    }
  }

  async function chooseFolder() {
    setBusy(true);
    setError(null);
    try {
      const folder = await activeHost().pickFolder();
      if (folder) await openWorkspace(folder);
    } catch {
      setError(vi.start.openFailed);
    } finally {
      setBusy(false);
    }
  }

  return (
    <main className="start-screen" data-testid="start-screen">
      <div className="start-card">
        <WindMark />
        <h1>{vi.app.title}</h1>
        <h2>{vi.start.heading}</h2>
        <p className="muted">{vi.start.lead}</p>
        <button
          type="button"
          className="primary"
          data-testid="open-folder"
          onClick={() => void chooseFolder()}
          disabled={busy}
        >
          {vi.start.openFolder}
        </button>
        {error ? <p className="error-text">{error}</p> : null}
        <h3>{vi.start.recent}</h3>
        {recent.length === 0 ? (
          <p className="muted">{vi.start.none}</p>
        ) : (
          <ul className="recent-list">
            {recent.map((workspace) => (
              <li key={workspace.workspace_id}>
                <div>
                  <strong>{workspace.name}</strong>
                  <code className="recent-root">{workspace.root}</code>
                </div>
                <button
                  type="button"
                  className="ghost small"
                  data-testid="recent-open"
                  data-root={workspace.root}
                  onClick={() => void open(workspace.root)}
                  disabled={busy}
                >
                  {vi.start.open}
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </main>
  );
}
