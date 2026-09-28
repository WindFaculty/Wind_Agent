/**
 * Run: the live view of the open task. Ported from `ui/render.js:130-207`,
 * `ui/app.js:13-30, 189-214` and the `#tab-run` markup at
 * `ui/index.html:143-177`.
 */
import { useState } from "react";
import { call } from "../lib/invoke";
import { useDesktop } from "../lib/desktop";
import { EVENT_TAIL, TERMINAL_STATES, turnSummary } from "../lib/format";
import { Badge, Muted, Subhead } from "../components/atoms";
import {
  DelegationPanel,
  DeliverableView,
  ToolHistoryPanel,
  ToolUsagePanel,
} from "../components/views";
import type { TaskControlName, TaskView } from "../bindings";

/** The controls `apply_control` accepts (`main.rs:288-293`). */
type Control = TaskControlName;

type RowControl = Control | "complete";

const CONTROL_LABELS: Record<RowControl, string> = {
  pause: "Pause",
  resume: "Resume",
  complete: "Complete",
  cancel: "Cancel",
  emergency_stop: "Emergency stop",
};

const CONTROL_ORDER: readonly RowControl[] = [
  "pause",
  "resume",
  "complete",
  "cancel",
  "emergency_stop",
];

const CONTROL_HANDLERS: Record<RowControl, "apply_control" | "complete_task"> = {
  pause: "apply_control",
  resume: "apply_control",
  complete: "complete_task",
  cancel: "apply_control",
  emergency_stop: "apply_control",
};

function controlAvailability(
  control: RowControl,
  sessionState: string,
  emergencyStopped: boolean,
): { enabled: boolean; reason: string } {
  const terminal = (TERMINAL_STATES as readonly string[]).includes(sessionState);
  switch (control) {
    case "pause":
      return {
        enabled: sessionState === "ACTIVE",
        reason: "Pause is available while the session is active.",
      };
    case "resume":
      return {
        enabled: sessionState === "PAUSED",
        reason: "Resume is available while the session is paused.",
      };
    case "complete":
      return {
        enabled: sessionState === "ACTIVE" && !terminal,
        reason: "Complete needs an active, non-terminal session.",
      };
    case "cancel":
      return { enabled: !terminal, reason: "This session is already terminal." };
    case "emergency_stop":
      return {
        enabled: !emergencyStopped,
        reason: "The host is already emergency-stopped.",
      };
  }
}

export function RunSummary({ task }: { task: TaskView }) {
  return (
    <p className="muted" id="run-tree-summary" style={{ fontSize: "13px", fontWeight: 500 }}>
      {turnSummary(task)}
    </p>
  );
}

export function RunPanel() {
  const { run, openTaskId, onboarding, runsNotice, note, fail, refreshTasks } = useDesktop();
  const [controlNote, setControlNote] = useState<string | null>(null);

  if (!openTaskId) {
    return (
      <section id="tab-run" data-panel="run">
        <div className="page-head">
          <h2>Run</h2>
          <Muted>Live execution for the open task: turns, delegation, tools and deliverable.</Muted>
        </div>
        <div className="panel" style={{ textAlign: "center", padding: "48px 24px" }}>
          {runsNotice ? (
            <Muted id="run-notice" style={{ color: "var(--warn)", marginBottom: 12 }}>
              {runsNotice}
            </Muted>
          ) : null}
          <Muted id="run-empty" style={{ fontSize: "14px" }}>
            Open a task from Tasks to see its run.
          </Muted>
        </div>
      </section>
    );
  }

  if (!run) {
    return (
      <section id="tab-run" data-panel="run">
        <div className="page-head">
          <h2>Run</h2>
        </div>
        <div className="panel">
          <Muted>Loading the run for {openTaskId}…</Muted>
        </div>
      </section>
    );
  }

  const { task } = run;
  const turnRows = task.turn_rows ?? [];
  const agentRows = task.agent_rows ?? [];
  const emergencyStopped = Boolean(onboarding?.host.emergency_stopped);

  async function apply(control: RowControl) {
    if (!openTaskId) return;
    if (control === "cancel" || control === "emergency_stop") {
      if (!window.confirm(`Apply ${control}?`)) return;
    }
    try {
      if (CONTROL_HANDLERS[control] === "complete_task") {
        const completed = await call("complete_task", { taskId: openTaskId });
        setControlNote(`complete: ${completed.state}`);
      } else {
        const outcome = await call("apply_control", {
          taskId: openTaskId,
          control: control as Control,
        });
        setControlNote(`${control}: ${JSON.stringify(outcome)}`);
      }
      await refreshTasks();
    } catch (cause) {
      fail("control", cause);
    }
  }

  return (
    <section id="tab-run" data-panel="run">
      <div className="page-head">
        <h2>Run</h2>
        <Muted>Live execution for the open task: turns, delegation, tools and deliverable.</Muted>
      </div>

      <div className="panel" id="run-panel" style={{ marginTop: 0 }}>
        <div className="panel-head">
          <h2 id="run-title" style={{ fontSize: "16px", color: "var(--accent)" }}>
            {task.session_id}
          </h2>
          <span className="badge" id="run-state">
            <Badge state={task.session_state} />
          </span>
          <span className="muted" id="run-step" style={{ marginLeft: "auto" }}>
            {run.current_step ? `last event: ${run.current_step}` : ""}
          </span>
        </div>

        {/* Action Controls Toolbar */}
        <div className="row" style={{ padding: "8px 0 16px", borderBottom: "1px solid var(--line)" }}>
          {CONTROL_ORDER.map((control) => {
            const { enabled, reason } = controlAvailability(
              control,
              task.session_state,
              emergencyStopped,
            );
            return (
              <button
                key={control}
                data-control={control}
                className={
                  control === "complete"
                    ? "primary"
                    : control === "cancel" || control === "emergency_stop"
                      ? "danger"
                      : undefined
                }
                disabled={!enabled}
                title={enabled ? "" : reason}
                onClick={() => void apply(control)}
              >
                {CONTROL_LABELS[control]}
              </button>
            );
          })}
          <span className="muted" id="control-note" style={{ color: "var(--accent)" }}>
            {controlNote ?? note ?? ""}
          </span>
        </div>

        {/* KPI Stat Cards */}
        <div className="grid3" style={{ margin: "18px 0" }}>
          <div className="stat-card">
            <span className="stat-label">Execution Turns</span>
            <span className="stat-value mono">{task.turns}</span>
          </div>
          <div className="stat-card">
            <span className="stat-label">Sub-Agents</span>
            <span className="stat-value mono">{task.agents}</span>
          </div>
          <div className="stat-card">
            <span className="stat-label">Artifacts Produced</span>
            <span className="stat-value mono">{task.artifacts}</span>
          </div>
        </div>

        <div className="panel" style={{ background: "var(--surface-2)" }}>
          <Subhead>Turns &amp; agents</Subhead>
          <RunSummary task={task} />
          <p className="muted" id="run-note">
            {run.resnapshot_required ? `resnapshot: ${run.note}` : run.note}
          </p>

          <ul id="run-task-tree" className="events tree" style={{ marginTop: 12 }}>
            {turnRows.map((turn) => (
              <li key={turn.turn_id}>
                {`Turn ${turn.ordinal} · ${turn.state}`}
                {turn.execution_phase ? ` · ${turn.execution_phase}` : ""}
                {` · ${turn.turn_id}`}
                <ul>
                  {turn.tasks.length === 0 ? (
                    <li className="muted">No task rows for this turn</li>
                  ) : (
                    turn.tasks.map((child) => (
                      <li key={child.task_id}>{`Task · ${child.state} · ${child.task_id}`}</li>
                    ))
                  )}
                </ul>
              </li>
            ))}
            {agentRows.length > 0 ? (
              <li>
                Agents
                <ul>
                  {agentRows.map((agent) => (
                    <li key={agent.agent_id}>{`${agent.state} · ${agent.agent_id}`}</li>
                  ))}
                </ul>
              </li>
            ) : null}
            {turnRows.length === 0 && agentRows.length === 0 ? (
              <li className="muted">No host turn or task rows yet</li>
            ) : null}
          </ul>
        </div>

        <Subhead>Worker delegation</Subhead>
        <div id="run-delegation">
          <DelegationPanel value={run.worker_delegation} />
        </div>

        <div id="run-deliverable">
          <DeliverableView value={run.deliverable} />
        </div>

        <div className="grid2">
          <div id="run-tool-usage">
            <ToolUsagePanel value={run.tool_usage} />
          </div>
          <div id="run-tool-history">
            <ToolHistoryPanel value={run.tool_history} />
          </div>
        </div>

        <Subhead>Events</Subhead>
        <ul className="events" id="run-events">
          {run.events.slice(-EVENT_TAIL).map((event) => (
            <li key={event.sequence}>{`#${event.sequence} ${event.kind}`}</li>
          ))}
        </ul>
      </div>
    </section>
  );
}
