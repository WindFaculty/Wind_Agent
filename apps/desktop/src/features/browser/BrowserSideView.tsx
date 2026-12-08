import { ExternalLink, Globe, RefreshCw } from "lucide-react";
import { useEffect, useState } from "react";
import type { BrowserRunInfo } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useBrowserStore } from "../../state/browserStore";
import { activeHost, selectSession } from "../../state/runtime";
import { useUiStore } from "../../state/uiStore";

export function BrowserSideView({ workspaceId }: { workspaceId: string }) {
  const status = useBrowserStore((state) => state.status);
  const loading = useBrowserStore((state) => state.loadingStatus);
  const statusError = useBrowserStore((state) => state.statusError);
  const profileOpening = useBrowserStore((state) => state.profileOpening);
  const profileError = useBrowserStore((state) => state.profileError);
  const [profileMessage, setProfileMessage] = useState<string | null>(null);

  async function refresh() {
    try {
      await useBrowserStore.getState().loadStatus(activeHost());
    } catch {
      // statusError in store displays the failure state.
    }
  }

  useEffect(() => {
    void refresh();
  }, []);

  async function openProfile() {
    setProfileMessage(null);
    try {
      await useBrowserStore.getState().openProfile(activeHost());
      setProfileMessage(vi.browser.openProfileDone);
    } catch {
      // profileError in store displays the failure state.
    }
  }

  async function openRun(run: BrowserRunInfo) {
    useUiStore.getState().setInfoTab("browser");
    useUiStore.getState().setInfoVisible(true);
    try {
      await selectSession(workspaceId, run.session_id);
    } catch {
      // Session may belong to another workspace; still surface browser info tab.
    }
  }

  return (
    <div className="browser-side" data-testid="browser-side-view">
      <div className="browser-side-section">
        <div className="browser-side-head">
          <h3 className="browser-side-title">{vi.browser.statusTitle}</h3>
          <button
            type="button"
            className="ghost icon-button"
            data-testid="browser-status-refresh"
            aria-label={vi.browser.refresh}
            title={vi.browser.refresh}
            disabled={loading}
            onClick={() => void refresh()}
          >
            <RefreshCw size={13} aria-hidden="true" />
          </button>
        </div>

        {statusError ? <p className="error-text">{vi.browser.loadStatusFailed}</p> : null}

        {status ? (
          <dl className="browser-status-grid" data-testid="browser-status-grid">
            <dt>{vi.browser.edgeInstalled}</dt>
            <dd data-testid="browser-status-installed">
              {status.installed ? vi.browser.installedYes : vi.browser.installedNo}
            </dd>
            {status.edge_path ? (
              <>
                <dt>{vi.browser.edgePath}</dt>
                <dd className="browser-edge-path" data-testid="browser-edge-path" title={status.edge_path}>
                  {status.edge_path}
                </dd>
              </>
            ) : null}
            <dt>{vi.browser.profileState}</dt>
            <dd data-testid="browser-status-profile">
              {status.profile_exists ? vi.browser.profileExists : vi.browser.profileMissing}
            </dd>
            <dt>{vi.browser.runningState}</dt>
            <dd data-testid="browser-status-running">
              {status.running ? vi.browser.runningYes : vi.browser.runningNo}
            </dd>
          </dl>
        ) : (
          <p className="muted">{vi.common.loading}</p>
        )}

        <button
          type="button"
          className="small browser-open-profile-btn"
          data-testid="browser-open-profile"
          disabled={profileOpening || Boolean(status?.running)}
          onClick={() => void openProfile()}
        >
          <ExternalLink size={13} aria-hidden="true" />
          <span>{profileOpening ? vi.browser.openingProfile : vi.browser.openProfile}</span>
        </button>
        {profileMessage ? <p className="muted">{profileMessage}</p> : null}
        {profileError ? <p className="error-text">{vi.browser.openProfileFailed}</p> : null}
      </div>

      <div className="browser-side-section">
        <h3 className="browser-side-title">{vi.browser.runsTitle}</h3>
        {!status || status.runs.length === 0 ? (
          <p className="muted" data-testid="browser-runs-empty">
            {vi.browser.noRuns}
          </p>
        ) : (
          <ul className="browser-runs-list" data-testid="browser-runs-list">
            {status.runs.map((run) => (
              <li key={run.run_id}>
                <button
                  type="button"
                  className="browser-run-item"
                  data-testid="browser-run-item"
                  onClick={() => void openRun(run)}
                >
                  <Globe size={13} aria-hidden="true" />
                  <span className="browser-run-url" title={run.url ?? run.run_id}>
                    {run.url ?? run.run_id}
                  </span>
                  <span className={`browser-state-badge browser-state-${run.state}`}>
                    {vi.browser.states[run.state]}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}
