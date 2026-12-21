import { useEffect, useMemo, useRef, useState } from "react";
import type { OrchRun } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { useOrchestrationStore } from "../../state/orchestrationStore";
import { useSettingsStore } from "../../state/settingsStore";
import { useWorkspaceStore, type WorkspaceEntry } from "../../state/workspaceStore";
import { focusManagerRow, LoadState, managerTime } from "../manager/managerQuery";
import {
  resolveRunWorkspace,
  runVisibleInWorkspace,
} from "./orchestrationActions";
import { OrchestrationRunDialog } from "./OrchestrationRunDialog";

function coordinatorTitle(run: OrchRun, workspaces: Record<string, WorkspaceEntry>): string {
  for (const entry of Object.values(workspaces)) {
    const session = entry.sessions.find(
      (item) => item.session_id === run.coordinator_session_id,
    );
    if (session?.title) return session.title;
  }
  return run.coordinator_session_id;
}

export interface OrchestrationRunListProps {
  host: HostClient;
  runs?: OrchRun[];
  runsFailed: boolean;
  workspaces: Record<string, WorkspaceEntry>;
  activeWorkspaceId?: string;
  onReload: () => void;
}

/** Presentational Run list + workspace filter + open dialog (testable statically). */
export function OrchestrationRunList({
  host,
  runs,
  runsFailed,
  workspaces,
  activeWorkspaceId,
  onReload,
}: OrchestrationRunListProps) {
  const strings = vi.orchestration;
  const [allWorkspaces, setAllWorkspaces] = useState(false);
  const [openRunId, setOpenRunId] = useState<string>();
  const opener = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (openRunId === undefined && opener.current?.isConnected) {
      opener.current.focus();
      opener.current = null;
    }
  }, [openRunId]);

  const visibleRuns = useMemo(
    () =>
      (runs ?? []).filter((run) =>
        runVisibleInWorkspace(run, activeWorkspaceId, allWorkspaces),
      ),
    [runs, activeWorkspaceId, allWorkspaces],
  );

  const openRun = openRunId ? runs?.find((run) => run.id === openRunId) : undefined;
  const openWorkspaceId = openRun
    ? resolveRunWorkspace(openRun, activeWorkspaceId)
    : (activeWorkspaceId ?? "");

  return (
    <section aria-label={strings.title} data-testid="orch-section">
      <h3>{strings.title}</h3>
      <div className="manager-field">
        <label className="orch-filter">
          <input
            type="checkbox"
            checked={allWorkspaces}
            onChange={(event) => setAllWorkspaces(event.target.checked)}
          />
          <span>{strings.allWorkspaces}</span>
        </label>
        <button type="button" className="small" onClick={onReload}>
          {strings.reload}
        </button>
      </div>
      {!runs ? (
        runsFailed ? (
          <LoadState label={strings.title} error="internal" reload={onReload} />
        ) : (
          <p role="status">{vi.common.loading}</p>
        )
      ) : visibleRuns.length === 0 ? (
        <p className="muted">{strings.emptyRuns}</p>
      ) : (
        <ul className="manager-list" aria-label={strings.runs} onKeyDown={focusManagerRow}>
          {visibleRuns.map((run) => (
            <li key={run.id}>
              <button
                type="button"
                data-manager-row
                className="ghost manager-row"
                aria-label={strings.openRun(
                  run.objective,
                  coordinatorTitle(run, workspaces),
                  run.id,
                )}
                onClick={(event) => {
                  opener.current = event.currentTarget;
                  setOpenRunId(run.id);
                }}
              >
                <strong>{run.objective}</strong>
                <span>{coordinatorTitle(run, workspaces)}</span>
                <span>{managerTime(run.updated_ms)}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
      {openRunId ? (
        <OrchestrationRunDialog
          host={host}
          runId={openRunId}
          workspaceId={openWorkspaceId}
          onClose={() => setOpenRunId(undefined)}
        />
      ) : null}
    </section>
  );
}

/** Manager section: hidden unless `orchestration.enabled` is on. */
export function OrchestrationSection({ host }: { host: HostClient }) {
  const enabled = useSettingsStore((state) => state.settings.orchestration?.enabled === true);
  const runs = useOrchestrationStore((state) => state.runs);
  const runsFailed = useOrchestrationStore((state) => state.runsFailed);
  const activeWorkspaceId = useWorkspaceStore((state) => state.activeWorkspaceId);
  const workspaces = useWorkspaceStore((state) => state.workspaces);

  useEffect(() => {
    if (enabled) void useOrchestrationStore.getState().refreshRuns(host);
  }, [host, enabled]);

  if (!enabled) return null;
  return (
    <OrchestrationRunList
      host={host}
      runs={runs}
      runsFailed={runsFailed}
      workspaces={workspaces}
      activeWorkspaceId={activeWorkspaceId}
      onReload={() => void useOrchestrationStore.getState().refreshRuns(host)}
    />
  );
}
