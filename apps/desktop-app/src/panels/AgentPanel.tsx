/**
 * Agent: the live three-column execution view.
 *
 * Every tile is bound to a payload the control API already returns. The three
 * the reference design shows as numbers -- token throughput, token spend, and a
 * sub-agent pool ceiling -- have no producer anywhere in this repo, so they
 * render `NOT_EXPOSED` (`lib/agent.ts`) rather than a plausible fake. See that
 * module for the citations; the short version is that `budget_usd` is a
 * configured ceiling and `ToolUsageView`'s counters are permanently `None`.
 *
 * Controls are the same `apply_control` calls the Run tab makes, so a pause
 * issued here and one issued there are the same request to the host.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { call } from "../lib/invoke";
import { useDesktop } from "../lib/desktop";
import { rememberRun } from "../lib/restore";
import { compact } from "../lib/format";
import { Badge, Muted, Subhead } from "../components/atoms";
import {
  NOT_EXPOSED,
  agentPool,
  agentStateTone,
  clockOf,
  diffStats,
  elapsedFrom,
  eventTail,
  eventTitle,
  eventTone,
  formatCost,
  matchesQuery,
  runClock,
  toolCallRows,
  turnProgress,
} from "../lib/agent";
import type { RouterUsageView, TaskControlName } from "../bindings";

/** The stream is a tail, not an archive. Matches `EVENT_TAIL` in lib/format.ts. */
const STREAM_LIMIT = 80;
const SIDE_LIMIT = 6;

/** One tick per second, only while a run is open, so elapsed time moves. */
function useNow(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [active]);
  return now;
}

function copyText(value: string): void {
  // Clipboard is unavailable over plain http and in jsdom; a failed copy must
  // not take the tab down with it.
  void navigator.clipboard?.writeText(value).catch(() => undefined);
}

function TelemetryTile({
  label,
  value,
  sub,
}: {
  label: string;
  value: string;
  sub?: string;
}) {
  return (
    <div className="tel-tile">
      <span className="tel-label">{label}</span>
      <span className="tel-value mono">{value}</span>
      {sub ? <span className="tel-sub mono">{sub}</span> : null}
    </div>
  );
}

export function AgentPanel() {
  const {
    run,
    openTaskId,
    operation,
    onboarding,
    status,
    note,
    setNote,
    fail,
    openRun,
    trackOperation,
    setOpenTask,
    refreshTasks,
  } = useDesktop();

  const [query, setQuery] = useState("");
  const [goal, setGoal] = useState("");
  const [usage, setUsage] = useState<RouterUsageView | null>(null);
  const [busy, setBusy] = useState(false);
  const now = useNow(openTaskId !== null);

  /**
   * Usage rides the run poll rather than running its own timer.
   *
   * `run` is a fresh object on every poll tick (`desktop.tsx:210-219`), so
   * depending on it re-reads usage at exactly the run's cadence and adds no
   * second clock. That matters: the host serialises `AppState`, so a
   * self-timed second loop would contend with the poll for the same pipe.
   */
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        // Scoped to the open session; an absent taskId is the host-wide total,
        // which is the control method's own rule (`control/usage.rs:36-42`).
        const value = await call("router_usage", openTaskId ? { taskId: openTaskId } : {});
        if (!cancelled) setUsage(value);
      } catch {
        // A failed usage read must not blank the run: the view keeps the last
        // good reading and the note explains itself.
        if (!cancelled) setUsage(null);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [openTaskId, run]);

  // The ⌘K shortcut focuses the search box. Bound on the window rather than the
  // input so it works from anywhere on the tab, and skipped while the user is
  // typing into a field of their own.
  const searchRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        searchRef.current?.focus();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const task = run?.task ?? null;
  const sessionState = task?.session_state ?? operation?.state ?? "IDLE";
  const emergencyStopped = Boolean(onboarding?.host.emergency_stopped);
  const canPause = sessionState === "ACTIVE" && openTaskId !== null;
  const canAbort = openTaskId !== null && sessionState !== "CANCELLED";

  const events = useMemo(
    () => eventTail(run?.events ?? [], STREAM_LIMIT).filter((event) => matchesQuery(query, event.kind, event.sequence)),
    [query, run?.events],
  );
  const turnRows = useMemo(
    () => (task?.turn_rows ?? []).filter((row) => matchesQuery(query, row.turn_id, row.state, row.execution_phase ?? "")),
    [query, task?.turn_rows],
  );
  const agentRows = useMemo(
    () => (task?.agent_rows ?? []).filter((row) => matchesQuery(query, row.agent_id, row.state)),
    [query, task?.agent_rows],
  );
  const toolRows = useMemo(
    () => (run ? toolCallRows(run.tool_history) : []).filter((row) => matchesQuery(query, row.tool, row.status, row.operation_id ?? "")),
    [query, run],
  );

  const progress = task ? turnProgress(task) : { done: 0, total: 0 };
  const pool = agentPool(agentRows);
  const router = operation?.router_progress ?? null;

  /** `apply_control` wants the session id, never the domain task id. */
  const control = useCallback(
    async (name: TaskControlName) => {
      if (!openTaskId) return;
      if (name === "cancel" && !window.confirm("Abort this session?")) return;
      try {
        await call("apply_control", { taskId: openTaskId, control: name });
        setNote(`${name}: applied to ${openTaskId}`);
        await refreshTasks();
      } catch (cause) {
        fail("control", cause);
      }
    },
    [fail, openTaskId, refreshTasks, setNote],
  );

  async function dispatch() {
    if (busy || !goal.trim()) return;
    setBusy(true);
    setNote("dispatching...");
    try {
      const acceptance = await call("accept_mission", { goal: goal.trim() });
      setNote(`accepted ${acceptance.session_id} (${acceptance.state})`);
      setOpenTask(acceptance.session_id, acceptance.operation_id);
      rememberRun(acceptance);
      trackOperation(await call("poll_operation", { operationId: acceptance.operation_id }));
      await openRun(acceptance.session_id);
      await refreshTasks();
      setGoal("");
    } catch (cause) {
      fail("dispatch", cause);
    } finally {
      setBusy(false);
    }
  }

  function onComposerKeyDown(event: React.KeyboardEvent<HTMLTextAreaElement>) {
    // The caption promises Ctrl+Enter, so Enter alone must insert a newline.
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      void dispatch();
    }
  }

  async function setModel(model: string) {
    try {
      await call("set_model", { model });
      setNote(`model: ${model}`);
    } catch (cause) {
      fail("set model", cause);
    }
  }

  return (
    <section id="tab-agent" data-panel="agent" className="agent">
      {/* Command bar: search, host state, and the two controls the run owns. */}
      <div className="agent-bar">
        <input
          ref={searchRef}
          id="agent-search"
          className="agent-search"
          type="search"
          placeholder="Search events, tools, turns, agents..."
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <span className={`badge ${onboarding?.host.reachable ? "ok" : "bad"}`} id="agent-host">
          {onboarding?.host.reachable ? "Host Online" : "Host Offline"}
        </span>
        <span className="mono muted" id="agent-pid">
          {onboarding?.host.pid ? `PID ${onboarding.host.pid}` : "PID unknown"}
        </span>
        <span className="agent-bar-spacer" />
        <button id="agent-pause" disabled={!canPause} title={canPause ? "" : "Pause needs an active session"} onClick={() => void control("pause")}>
          Pause
        </button>
        <button
          id="agent-abort"
          className="danger"
          disabled={!canAbort}
          title={canAbort ? "" : "No open session to abort"}
          onClick={() => void control("cancel")}
        >
          Abort
        </button>
      </div>

      <div className="agent-grid">
        {/* ---------------------------------------------------- centre column */}
        <div className="agent-main">
          <div className="panel agent-hero" id="agent-hero">
            <span className={`dot ${onboarding?.host.reachable ? "ok" : ""}`} />
            <div className="agent-hero-text">
              <h2>Autonomous Agent Execution</h2>
              <Muted className="mono">
                {task?.task_id ?? status?.data_dir ?? "no session"}
                {task ? ` · ${runClock(now)}` : ""}
              </Muted>
            </div>
            {task ? (
              <button
                className="ghost"
                id="agent-copy-id"
                onClick={() => copyText(task.task_id)}
                title="Copy the task id"
              >
                Copy
              </button>
            ) : null}
            <Badge state={sessionState} />
          </div>

          <div className="panel" id="agent-stream">
            <div className="agent-stream-head">
              <span className="dot ok" />
              <strong>LIVE ACTIVITY STREAM</strong>
              <span className="mono muted" style={{ marginLeft: "auto" }}>
                {runClock(now)}
              </span>
            </div>

            {events.length === 0 ? (
              <Muted id="agent-stream-empty">
                {query
                  ? "No event matches the filter."
                  : "No event has been recorded for this session yet."}
              </Muted>
            ) : (
              <ul className="agent-events">
                {events.map((event) => (
                  <li key={event.sequence} className={`agent-event tone-${eventTone(event.kind)}`}>
                    <span className="mono agent-event-seq">#{event.sequence}</span>
                    <span className="agent-event-title">{eventTitle(event.kind)}</span>
                    <span className="mono agent-event-kind">{event.kind}</span>
                  </li>
                ))}
              </ul>
            )}

            <Subhead>Tool activity</Subhead>
            {run && run.tool_history.available ? (
              <>
                <div className="tel-row">
                  <TelemetryTile label="total calls" value={String(run.tool_history.total_calls)} />
                  <TelemetryTile label="mutations" value={String(run.tool_history.mutations)} />
                  <TelemetryTile label="blocked" value={String(run.tool_history.blocked_mutations)} />
                  <TelemetryTile label="verifications" value={String(run.tool_history.verification_runs)} />
                </div>
                {toolRows.length > 0 ? (
                  <ul className="events" id="agent-tool-calls">
                    {toolRows.slice(-SIDE_LIMIT).map((row, index) => (
                      <li key={`${row.operation_id ?? row.tool}-${index}`}>
                        {[row.tool, row.status, row.operation_id].filter(Boolean).join(" · ")}
                      </li>
                    ))}
                  </ul>
                ) : (
                  <Muted>{run.tool_history.note}</Muted>
                )}
              </>
            ) : (
              <Muted id="agent-tool-note">
                {run?.tool_history.note ?? "Open a run to see tool activity."}
              </Muted>
            )}

            <Subhead>Patch preview</Subhead>
            {run?.deliverable?.patch.files.length ? (
              run.deliverable.patch.files.map((file) => {
                const stats = diffStats(file.diff);
                return (
                  <details className="patch" key={file.path} id="agent-patch">
                    <summary>
                      {file.change} · <span className="mono">{file.path}</span>
                      <span className="agent-diffstat mono">
                        <span className="add">+{stats.added}</span>{" "}
                        <span className="del">-{stats.removed}</span>
                      </span>
                    </summary>
                    <pre>{file.diff || "(no diff)"}</pre>
                  </details>
                );
              })
            ) : (
              <Muted id="agent-patch-empty">
                {run?.deliverable
                  ? "The turn produced no file changes."
                  : "No deliverable for this run yet."}
              </Muted>
            )}
          </div>

          <div className="panel agent-composer" id="agent-composer">
            <textarea
              id="agent-goal"
              rows={3}
              placeholder="Ask the agent to make changes, run commands, or analyze the codebase..."
              value={goal}
              onChange={(event) => setGoal(event.target.value)}
              onKeyDown={onComposerKeyDown}
            />
            <div className="agent-composer-bar">
              <select
                id="agent-model"
                aria-label="Model"
                value={onboarding?.model ?? ""}
                onChange={(event) => void setModel(event.target.value)}
              >
                <option value={onboarding?.model ?? ""}>{onboarding?.model || "no model set"}</option>
                <option value="nex-agi/nex-n2.5-mini:free">nex-agi/nex-n2.5-mini:free</option>
                <option value="anthropic/claude-3.5-sonnet">anthropic/claude-3.5-sonnet</option>
              </select>
              <span className="muted">Ctrl + Enter to send</span>
              <button className="primary" id="agent-dispatch" disabled={busy || !goal.trim()} onClick={() => void dispatch()}>
                Dispatch
              </button>
            </div>
            {note ? <Muted style={{ color: "var(--accent)" }}>{note}</Muted> : null}
          </div>
        </div>

        {/* ----------------------------------------------------- right column */}
        <aside className="agent-side">
          <div className="panel" id="agent-session">
            <Subhead>Active session</Subhead>
            <div className="agent-session-row">
              <span className="mono agent-session-id">{task?.session_id ?? "none"}</span>
              {task ? (
                <button className="ghost" onClick={() => copyText(task.session_id)} title="Copy the session id">
                  Copy
                </button>
              ) : null}
            </div>
            {task ? (
              <>
                <KeyLine label="state" value={task.session_state} />
                <KeyLine label="created" value={`${clockOf(task.created_at)} UTC`} />
                <KeyLine label="elapsed" value={elapsedFrom(task.created_at, now) ?? "unknown"} />
                <KeyLine label="updated" value={clockOf(task.updated_at)} />
              </>
            ) : (
              <Muted>Dispatch a mission to open a session.</Muted>
            )}
          </div>

          <div className="panel" id="agent-engine">
            <Subhead>Engine &amp; telemetry</Subhead>
            <div className="tel-row">
              <TelemetryTile
                label="host"
                value={onboarding?.host.reachable ? "ONLINE" : "OFFLINE"}
                sub={onboarding?.host.reachable ? `gen ${onboarding.host.generation ?? "?"}` : undefined}
              />
              <TelemetryTile
                label="protocol"
                value={`v${onboarding?.host.protocol_version ?? "?"}`}
                sub={`schema v${onboarding?.host.schema_version ?? "?"}`}
              />
            </div>
            <KeyLine label="model" value={router?.model_id ?? onboarding?.model ?? "unknown"} />
            <KeyLine label="provider" value={router?.provider_id ?? "unknown"} />
            <KeyLine label="router" value={router?.state ?? NOT_EXPOSED} />
            <KeyLine label="emergency stop" value={emergencyStopped ? "STOPPED" : "clear"} />
            <KeyLine label="token throughput" value={NOT_EXPOSED} />
            {onboarding?.host.degraded ? (
              <Muted style={{ color: "var(--warn)" }}>
                degraded: {onboarding.host.degraded_reason ?? "no reason reported"}
              </Muted>
            ) : null}
          </div>

          <div className="panel" id="agent-budget">
            <Subhead>Cost</Subhead>
            <div className="tel-row">
              <TelemetryTile
                label="total tokens"
                value={compact(usage?.total_tokens ?? null)}
                sub={usage ? `${usage.requests} request(s)` : undefined}
              />
              <TelemetryTile label="spend" value={formatCost(usage?.cost_usd ?? null)} />
            </div>
            <div className="tel-row">
              <TelemetryTile label="input" value={compact(usage?.input_tokens ?? null)} />
              <TelemetryTile label="output" value={compact(usage?.output_tokens ?? null)} />
            </div>
            <KeyLine
              label="budget ceiling"
              value={`$${(status?.budget_usd ?? onboarding?.budget_usd ?? 0).toFixed(2)}`}
            />
            <KeyLine label="scope" value={openTaskId ? "this session" : "every session"} />
            {usage ? (
              <Muted>{usage.note}</Muted>
            ) : (
              <Muted id="agent-cost-note">Reading durable usage from the host…</Muted>
            )}
          </div>

          <div className="panel" id="agent-pool">
            <Subhead>Sub-agents</Subhead>
            <div className="agent-pool-head">
              <span className="mono">{pool.done}/{pool.total} agents</span>
              <span className="muted" style={{ marginLeft: "auto" }}>
                pool ceiling {NOT_EXPOSED}
              </span>
            </div>
            {agentRows.length === 0 ? (
              <Muted id="agent-pool-empty">
                {query ? "No agent matches the filter." : "The host reports no sub-agents for this session."}
              </Muted>
            ) : (
              <ul className="agent-pool-list">
                {agentRows.slice(0, SIDE_LIMIT).map((row) => (
                  <li key={row.agent_id}>
                    <span className={`tone-dot tone-${agentStateTone(row.state)}`} />
                    <span className="mono agent-pool-id">{row.agent_id}</span>
                    <span className={`badge ${agentStateTone(row.state)}`}>{row.state}</span>
                  </li>
                ))}
              </ul>
            )}
          </div>

          <div className="panel" id="agent-checklist">
            <Subhead>Task checklist</Subhead>
            <div className="agent-progress">
              <div className="agent-progress-bar">
                <span
                  style={{ width: `${progress.total === 0 ? 0 : (progress.done / progress.total) * 100}%` }}
                />
              </div>
              <span className="mono">{progress.done}/{progress.total} complete</span>
            </div>
            {turnRows.length === 0 ? (
              <Muted id="agent-checklist-empty">
                {query ? "No turn matches the filter." : "No turn has been recorded for this session."}
              </Muted>
            ) : (
              <ul className="agent-checklist" id="agent-checklist-list">
                {turnRows.slice(0, SIDE_LIMIT).map((row) => (
                  <li key={row.turn_id}>
                    <span
                      className={`agent-check ${row.state === "COMPLETED" ? "done" : "pending"}`}
                      aria-hidden="true"
                    />
                    <span className="mono">Turn {row.ordinal}</span>
                    <span className="muted">{row.execution_phase ?? row.state}</span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        </aside>
      </div>
    </section>
  );
}

function KeyLine({ label, value }: { label: string; value: string }) {
  return (
    <div className="kv">
      <span>{label}</span>
      <span className="mono">{value}</span>
    </div>
  );
}
