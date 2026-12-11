import { useRef, useState } from "react";
import type { PlanExecutePlace } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useSessionStore, type PlanProposal, type SessionRecord } from "../../state/sessionStore";
import { Markdown } from "../chat/Markdown";
import { TodoList } from "../chat/TodoList";
import { SpecPanel } from "./SpecPanel";
import { executePlan, openPlanningFile } from "./planningActions";

const strings = vi.planning;

export function pendingPlanCount(session?: SessionRecord): number {
  const latest = session?.plans[0]?.proposal.plan_id;
  return latest && !session?.executedPlans.has(latest) ? 1 : 0;
}

export function ProposedPlans({
  plans, executed, disabled, running, onExecute, onOpen,
}: {
  plans: readonly PlanProposal[];
  executed: ReadonlySet<string>;
  disabled: boolean;
  running?: boolean;
  onExecute: (plan: PlanProposal, place: PlanExecutePlace) => void;
  onOpen: (path: string) => void;
}) {
  return plans.map((plan, index) => {
    const ran = executed.has(plan.plan_id);
    const status = index === 0 ? strings.latest : strings.superseded;
    const unavailable = index > 0 ? strings.superseded : ran ? strings.executed : undefined;
    return (
      <section className="planning-card" key={`${plan.plan_id}-${index}`}>
        <h4>{plan.title ?? plan.plan_id}</h4>
        <span className="muted">● {status}{ran ? ` · ${strings.executed}` : ""}</span>
        <p className="muted">{plan.path}</p>
        <Markdown text={plan.text} />
        <div className="planning-actions">
          <button type="button" className="small" onClick={() => onOpen(plan.path)}>
            {strings.openEditor}
          </button>
          <button
            type="button" className="small" title={unavailable}
            disabled={disabled || running || unavailable !== undefined}
            onClick={() => onExecute(plan, "here")}
          >
            {strings.executeHere}
          </button>
          <button
            type="button" className="small" title={unavailable}
            disabled={disabled || unavailable !== undefined}
            onClick={() => onExecute(plan, "new_session")}
          >
            {strings.executeNew}
          </button>
        </div>
      </section>
    );
  });
}

export function PlanPanel({ sessionId, workspaceId }: { sessionId: string; workspaceId: string }) {
  const session = useSessionStore((state) => state.sessions[sessionId]);
  const submitting = useRef(false);
  const [busy, setBusy] = useState(false);
  const [submitted, setSubmitted] = useState<string>();
  const [error, setError] = useState<string>();
  const executed = new Set(session?.executedPlans);
  if (submitted) executed.add(submitted);
  const plans = session?.plans.map((entry) => entry.proposal) ?? [];
  const loading = !session?.loaded || session.loadingPlanHistory;
  const running = session?.currentTurnId !== undefined;

  async function execute(plan: PlanProposal, place: PlanExecutePlace) {
    if (submitting.current || (running && place === "here") || loading || plans[0]?.plan_id !== plan.plan_id ||
      executed.has(plan.plan_id)) return;
    submitting.current = true;
    setBusy(true);
    setError(undefined);
    try {
      const failure = await executePlan(activeHost(), {
        session_id: sessionId,
        target: { kind: "plan", id: plan.plan_id },
        place,
      }, workspaceId, plan.title);
      if (failure) setError(failure);
      else setSubmitted(plan.plan_id);
    } catch {
      setError(strings.executeFailed);
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  }

  return (
    <div className="planning-panel">
      {loading ? <p className="muted" role="status">{strings.historyLoading}</p> : null}
      {session?.planHistoryError ? <p className="error-text" role="alert">{strings.historyFailed}</p> : null}
      {!loading && plans.length === 0 ? <p className="muted">{strings.noPlan}</p> : null}
      <ProposedPlans
        plans={plans}
        executed={executed}
        disabled={busy || loading}
        running={running}
        onOpen={(path) => void openPlanningFile(workspaceId, path).then(setError)}
        onExecute={(plan, place) => void execute(plan, place)}
      />
      {error ? <p className="error-text" role="alert">{error}</p> : null}
      {session?.spec ? (
        <SpecPanel
          key={session.spec.update.spec_id}
          workspaceId={workspaceId}
          sessionId={sessionId}
          spec={session.spec.update}
          running={running}
        />
      ) : null}
      {session?.todo.length ? <TodoList items={session.todo} /> : null}
    </div>
  );
}
