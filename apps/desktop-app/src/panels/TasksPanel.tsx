/**
 * Tasks: the session table and the approvals waiting on them. Ported from
 * `ui/commands.js:20-94` and the `#tab-tasks` markup at `ui/index.html:118-142`.
 */
import { useCallback, useEffect, useState } from "react";
import { call } from "../lib/invoke";
import { useDesktop } from "../lib/desktop";
import { Badge, Muted } from "../components/atoms";
import { GrantList, GrantsUnavailable } from "../components/views";
import { IconTasks } from "../components/icons";
import type { GrantsView } from "../bindings";

export function TasksPanel({ onOpenRun }: { onOpenRun: (taskId: string) => void }) {
  const { tasks, refreshTasks, fail } = useDesktop();
  const [grants, setGrants] = useState<GrantsView | null>(null);

  const refreshGrants = useCallback(async () => {
    try {
      setGrants(await call("grants"));
    } catch (cause) {
      fail("grants", cause);
    }
  }, [fail]);

  // Read queue on mount
  useEffect(() => {
    void refreshGrants();
  }, [refreshGrants]);

  return (
    <section id="tab-tasks" data-panel="tasks">
      <div className="page-head">
        <h2>Tasks</h2>
        <Muted>Sessions on this host, and the approvals waiting on them.</Muted>
      </div>

      <div className="row" style={{ justifyContent: "space-between", marginBottom: 16 }}>
        <div style={{ display: "flex", gap: 12, alignItems: "center" }}>
          <button
            className="primary"
            onClick={() => {
              void refreshTasks();
              void refreshGrants();
            }}
          >
            <IconTasks />
            Refresh tasks
          </button>
          <span className="badge ok" style={{ fontSize: "12px" }}>
            {`${tasks.length} task(s)`}
          </span>
        </div>
      </div>

      {grants ? (
        grants.available ? (
          <div className="panel" id="approvals-panel" style={{ borderLeft: "4px solid var(--bad)" }}>
            <div className="panel-head">
              <h2>Waiting for approval</h2>
              <span className="badge bad" id="approvals-count">
                {grants.pending.length}
              </span>
              <span className="muted">{grants.note}</span>
            </div>
            <div id="approvals-list">
              <GrantList view={grants} />
            </div>
          </div>
        ) : (
          <GrantsUnavailable view={grants} />
        )
      ) : null}

      <div className="panel" style={{ padding: "14px 16px" }}>
        <table id="tasks-table">
          <thead>
            <tr>
              <th>Session</th>
              <th>State</th>
              <th>Revision</th>
              <th>Updated</th>
              <th style={{ textAlign: "right" }}>Actions</th>
            </tr>
          </thead>
          <tbody>
            {tasks.length === 0 ? (
              <tr>
                <td colSpan={5} style={{ textAlign: "center", color: "var(--muted)", padding: "24px 0" }}>
                  No sessions found on this host. Submit a mission to launch a task.
                </td>
              </tr>
            ) : (
              tasks.map((task) => (
                <tr key={task.session_id}>
                  <td className="mono" style={{ fontWeight: 600, color: "var(--accent)" }}>
                    {task.session_id}
                  </td>
                  <td>
                    <Badge state={task.session_state} />
                  </td>
                  <td className="mono">{task.revision}</td>
                  <td className="mono" style={{ color: "var(--muted)" }}>
                    {task.updated_at}
                  </td>
                  <td style={{ textAlign: "right" }}>
                    <button
                      className="primary"
                      style={{ padding: "5px 14px", fontSize: "12px" }}
                      data-open={task.session_id}
                      onClick={() => onOpenRun(task.session_id)}
                    >
                      Open
                    </button>
                  </td>
                </tr>
              ))
            )}
          </tbody>
        </table>
      </div>
    </section>
  );
}
