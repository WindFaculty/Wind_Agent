/**
 * Mission: the accept form and the operation it produces. Ported from
 * `ui/app.js:141-182` and the `#tab-mission` markup at `ui/index.html:88-116`.
 */
import { useState } from "react";
import { call } from "../lib/invoke";
import { useDesktop } from "../lib/desktop";
import { rememberRun } from "../lib/restore";
import { Badge, Muted } from "../components/atoms";
import { DeliverableView } from "../components/views";
import { IconMission, IconSparkles } from "../components/icons";

/** `ui/app.js:149-152` — one entry per non-empty line, blanks dropped. */
function lines(value: string): string[] {
  return value
    .split(/\r?\n/)
    .map((item) => item.trim())
    .filter(Boolean);
}

export function MissionPanel() {
  const { operation, note, setNote, fail, trackOperation, setOpenTask, refreshTasks, openRun } =
    useDesktop();
  const [goal, setGoal] = useState("");
  const [constraints, setConstraints] = useState("");
  const [criteria, setCriteria] = useState("");
  const [verifyCommand, setVerifyCommand] = useState("");
  const [verifyArgs, setVerifyArgs] = useState("");
  const [busy, setBusy] = useState(false);

  async function submit() {
    if (busy) return;
    setBusy(true);
    setNote("submitting...");
    try {
      const acceptance = await call("accept_mission", {
        goal,
        constraints: lines(constraints),
        acceptanceCriteria: lines(criteria),
        verifyCommand: verifyCommand || null,
        verifyArgs: verifyArgs.split(" ").filter(Boolean),
      });
      setNote(
        `accepted ${acceptance.session_id} -> ${acceptance.operation_id} (${acceptance.state}, key ${acceptance.idempotency_key})`,
      );
      setOpenTask(acceptance.session_id, acceptance.operation_id);
      rememberRun(acceptance);
      trackOperation(await call("poll_operation", { operationId: acceptance.operation_id }));
      await openRun(acceptance.session_id);
      await refreshTasks();
    } catch (cause) {
      fail("mission", cause);
      setNote(`mission failed: ${cause instanceof Error ? cause.message : String(cause)}`);
    } finally {
      setBusy(false);
    }
  }

  return (
    <section id="tab-mission" data-panel="mission">
      <div className="page-head">
        <h2>Mission</h2>
        <Muted>Goal, constraints, acceptance criteria and a verification command.</Muted>
      </div>

      <div className="studio-grid">
        <div className="studio-col-main">
          <div className="panel" style={{ marginTop: 0 }}>
            <div className="panel-head">
              <IconMission style={{ color: "var(--accent)" }} />
              <h2>Mission Specification</h2>
            </div>

            <div className="form-group">
              <label htmlFor="goal-input">Goal</label>
              <textarea
                id="goal-input"
                rows={4}
                placeholder="Use the filesystem tools to fix the bug in bug.txt ..."
                value={goal}
                onChange={(event) => setGoal(event.target.value)}
              />
            </div>

            <div className="grid2">
              <div className="form-group">
                <label htmlFor="constraints-input">Constraints (one per line)</label>
                <textarea
                  id="constraints-input"
                  rows={3}
                  placeholder="Keep the public API stable&#10;Do not touch config/router.json"
                  value={constraints}
                  onChange={(event) => setConstraints(event.target.value)}
                />
              </div>

              <div className="form-group">
                <label htmlFor="criteria-input">Acceptance criteria (one per line)</label>
                <textarea
                  id="criteria-input"
                  rows={3}
                  placeholder="The regression test passes&#10;No new clippy warnings"
                  value={criteria}
                  onChange={(event) => setCriteria(event.target.value)}
                />
              </div>
            </div>

            <div className="row" style={{ marginTop: 14, paddingTop: 14, borderTop: "1px solid var(--line)" }}>
              <label htmlFor="verify-command">Verify command</label>
              <input
                id="verify-command"
                type="text"
                placeholder="cmd"
                className="narrow"
                value={verifyCommand}
                onChange={(event) => setVerifyCommand(event.target.value)}
              />
              <input
                id="verify-args"
                type="text"
                placeholder="/C check.cmd"
                value={verifyArgs}
                onChange={(event) => setVerifyArgs(event.target.value)}
              />
              <button
                className="primary"
                id="mission-submit"
                disabled={busy}
                onClick={() => void submit()}
                style={{ padding: "9px 20px" }}
              >
                <IconSparkles />
                Submit mission
              </button>
            </div>

            {note ? <Muted style={{ marginTop: 8, color: "var(--accent)" }}>{note}</Muted> : null}
          </div>
        </div>

        <div className="studio-col-side">
          {operation ? (
            <div className="panel" id="operation-panel" style={{ marginTop: 0 }}>
              <div className="panel-head">
                <h2>Execution</h2>
                <span className="badge" id="op-state">
                  <Badge state={operation.state} />
                </span>
                <span className="badge" id="op-effect">
                  effect: {operation.effect_state}
                </span>
                <button
                  className="danger"
                  id="op-cancel"
                  style={{ marginLeft: "auto" }}
                  disabled={operation.terminal || operation.cancel_requested}
                  onClick={() =>
                    void (async () => {
                      try {
                        trackOperation(
                          await call("cancel_operation", { operationId: operation.operation_id }),
                        );
                      } catch (cause) {
                        fail("cancel", cause);
                      }
                    })()
                  }
                >
                  Cancel
                </button>
              </div>
              <Muted>
                {operation.note}
                {operation.router_progress
                  ? ` · ${operation.router_progress.state} (${operation.router_progress.model_id})`
                  : ""}
                {operation.cancel_requested ? " (cancel requested)" : ""}
              </Muted>
              <div id="op-deliverable" style={{ marginTop: 14 }}>
                <DeliverableView value={operation.deliverable} />
              </div>
            </div>
          ) : (
            <div className="panel" style={{ marginTop: 0 }}>
              <div className="panel-head">
                <h2>Execution Flow</h2>
              </div>
              <p className="muted">
                Submitting a mission creates an idempotent operation attached to an active session. Live outputs and deliverables will appear here.
              </p>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}
