import {
  AlertTriangle,
  Bot,
  Check,
  CheckCircle2,
  Circle,
  Clock,
  Cpu,
  FileCode2,
  FileText,
  Gauge,
  ListChecks,
  Loader2,
  NotebookPen,
  ShieldCheck,
  Sparkles,
  Target,
  XCircle,
} from "lucide-react";
import { useMemo, useRef, useState } from "react";
import type { PlanExecutePlace } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useCatalogStore } from "../../state/catalogStore";
import { activeHost } from "../../state/runtime";
import { latestUsage, safetyCounts, useSessionStore, type PlanProposal } from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import { composerMode } from "../planning/ModeSwitcher";
import { ProposedPlans } from "../planning/PlanPanel";
import { executePlan, openPlanningFile } from "../planning/planningActions";
import { SpecPanel } from "../planning/SpecPanel";
import { agentDot, describeAgentActivity, isAgentBusy } from "../vm/vmAgents";
import { contextUsagePercent } from "../workspace/StatusBar";
import {
  AUTONOMOUS_PHASES,
  autonomousThresholds,
  deriveSessionTelemetry,
  type AutonomousPhase,
  type AutonomousSpecRow,
  type ChecklistItemView,
  type ReviewSummaryView,
  type SubmissionSummaryView,
  type TodoItemStatus,
  type VerificationCheckView,
} from "./autonomousState";
import { SubagentCard } from "./SubagentCard";
import { formatTokenCount, modelFullName, routingTooltip, shortModelName } from "./turnFormat";
import { workbenchText } from "./workbenchText";

type RightTab = "overview" | "spec" | "checks" | "metrics";

function TodoStatusIcon({ status }: { status: TodoItemStatus }) {
  if (status === "completed") {
    return <CheckCircle2 size={14} className="wb-status-icon is-done" aria-hidden="true" />;
  }
  if (status === "in_progress") {
    return <Loader2 size={14} className="wb-status-icon is-running tool-spin" aria-hidden="true" />;
  }
  if (status === "blocked") {
    return <AlertTriangle size={14} className="wb-status-icon is-warn" aria-hidden="true" />;
  }
  if (status === "cancelled") {
    return <XCircle size={14} className="wb-status-icon is-muted" aria-hidden="true" />;
  }
  return <Circle size={14} className="wb-status-icon is-pending" aria-hidden="true" />;
}

function PhaseStepper({ current }: { current: AutonomousPhase }) {
  const currentIndex = AUTONOMOUS_PHASES.indexOf(current);
  return (
    <div className="wb-phase-block" data-testid="wb-phase-stepper" data-phase={current}>
      <div className="wb-phase-head">
        <span className="wb-section-kicker">{workbenchText.workflowTitle}</span>
        <span className="wb-phase-current">{workbenchText.workflowPhases[current]}</span>
      </div>
      <ol className="wb-phase-track">
        {AUTONOMOUS_PHASES.map((phase, index) => {
          const state =
            index < currentIndex
              ? "done"
              : index === currentIndex
                ? "active"
                : "upcoming";
          return (
            <li key={phase} className={`wb-phase-step is-${state}`}>
              <span className="wb-phase-dot" aria-hidden="true">
                {state === "done" ? <Check size={9} /> : null}
              </span>
              <span className="wb-phase-label">{workbenchText.workflowPhases[phase]}</span>
            </li>
          );
        })}
      </ol>
    </div>
  );
}

function ChecklistSection({
  items,
  compact,
}: {
  items: readonly ChecklistItemView[];
  compact?: boolean;
}) {
  const done = items.filter((item) => item.status === "completed").length;
  const percent = items.length > 0 ? Math.round((done / items.length) * 100) : 0;

  return (
    <section className="wb-card" data-testid="wb-todo-section">
      <header className="wb-card-head">
        <span className="wb-card-title">
          <ListChecks size={14} aria-hidden="true" />
          <span>{workbenchText.todoSectionTitle}</span>
        </span>
        {items.length > 0 ? (
          <span className="wb-card-meta">{workbenchText.todoProgress(done, items.length)}</span>
        ) : null}
      </header>

      {items.length === 0 ? (
        <p className="muted wb-card-empty">{workbenchText.todoEmpty}</p>
      ) : (
        <>
          <div className="wb-progress-bar" aria-hidden="true">
            <span style={{ width: `${percent}%` }} />
          </div>
          <ul className={`wb-todo-list${compact ? " is-compact" : ""}`}>
            {items.map((item) => (
              <li
                key={`${item.id}-${item.text}`}
                className={`wb-todo-row is-${item.status}`}
                data-status={item.status}
              >
                <TodoStatusIcon status={item.status} />
                <div className="wb-todo-body">
                  <div className="wb-todo-line">
                    <code className="wb-id-chip">{item.id}</code>
                    <span className="wb-todo-text">{item.text}</span>
                  </div>
                  {item.covers.length > 0 || item.reason ? (
                    <div className="wb-todo-sub">
                      {item.covers.length > 0 ? (
                        <span className="wb-covers-list">
                          <span className="muted">{workbenchText.todoCovers}</span>
                          {item.covers.map((specId) => (
                            <code key={specId} className="wb-spec-ref-chip">
                              {specId}
                            </code>
                          ))}
                        </span>
                      ) : null}
                      {item.reason ? (
                        <span className="wb-blocked-reason">
                          {`${workbenchText.todoBlockedReason} ${item.reason}`}
                        </span>
                      ) : null}
                    </div>
                  ) : null}
                </div>
                <span className={`wb-status-chip is-${item.status}`}>
                  {workbenchText.todoStatus[item.status]}
                </span>
              </li>
            ))}
          </ul>
        </>
      )}
    </section>
  );
}

function AutonomousSpecCard({
  rows,
  totalCount,
  coveredCount,
  openIds,
  truncated,
  detailed,
}: {
  rows: readonly AutonomousSpecRow[];
  totalCount: number;
  coveredCount: number;
  openIds: readonly string[];
  truncated: boolean;
  detailed: boolean;
}) {
  return (
    <section className="wb-card" data-testid="wb-spec-section">
      <header className="wb-card-head">
        <span className="wb-card-title">
          <ShieldCheck size={14} aria-hidden="true" />
          <span>{workbenchText.specSectionTitle}</span>
        </span>
        {totalCount > 0 ? (
          <span className="wb-card-meta">
            {workbenchText.specCoverage(coveredCount, totalCount)}
          </span>
        ) : null}
      </header>

      {totalCount > 0 ? (
        <div className="wb-spec-summary-strip">
          <span className={`wb-micro-pill${openIds.length === 0 ? " is-success" : " is-accent"}`}>
            {openIds.length === 0
              ? workbenchText.specAllClosed
              : workbenchText.specOpenCount(openIds.length)}
          </span>
          {openIds.map((id) => (
            <code key={id} className="wb-spec-ref-chip">
              {id}
            </code>
          ))}
        </div>
      ) : null}

      {rows.length === 0 ? (
        <p className="muted wb-card-empty">{workbenchText.specEmpty}</p>
      ) : (
        <ul className="wb-spec-list">
          {rows.map((row) => (
            <li
              key={row.id}
              className={`wb-spec-row is-${row.covered ? "completed" : row.status}`}
              data-spec-id={row.id}
            >
              <div className="wb-spec-row-head">
                <code className="wb-id-chip is-spec">{row.id}</code>
                {row.kind ? (
                  <span className="wb-kind-chip">{workbenchText.specRowKinds[row.kind]}</span>
                ) : null}
                <span className={`wb-status-chip is-${row.covered ? "completed" : row.status}`}>
                  {workbenchText.todoStatus[row.covered ? "completed" : row.status]}
                </span>
              </div>

              {row.specRef || row.text ? (
                <p className="wb-spec-ref-text">{row.specRef ?? row.text}</p>
              ) : null}

              {row.expected ? (
                <p className="wb-spec-kv">
                  <span className="wb-spec-k">{workbenchText.specExpectedLabel}</span>
                  <span>{row.expected}</span>
                </p>
              ) : null}

              {row.probe && (detailed || !row.expected) ? (
                <div className="wb-spec-probe">
                  <span className="wb-spec-k">{workbenchText.specProbeLabel}</span>
                  <code>{row.probe}</code>
                </div>
              ) : null}

              {detailed && row.exemption ? (
                <p className="wb-spec-kv">
                  <span className="wb-spec-k">{workbenchText.specExemptionLabel}</span>
                  <span>{row.exemption}</span>
                </p>
              ) : null}

              {row.reason ? (
                <p className="wb-spec-kv is-warn">
                  <span className="wb-spec-k">{workbenchText.specReasonLabel}</span>
                  <span>{row.reason}</span>
                </p>
              ) : null}
            </li>
          ))}
        </ul>
      )}

      {truncated ? <p className="muted wb-card-note">{workbenchText.specTruncatedNote}</p> : null}
    </section>
  );
}

function ReviewAndSubmitSection({
  workspaceId,
  review,
  submission,
}: {
  workspaceId: string;
  review?: ReviewSummaryView;
  submission?: SubmissionSummaryView;
}) {
  const [openError, setOpenError] = useState<string | undefined>(undefined);
  if (!review && !submission) return null;

  return (
    <div className="wb-stack">
      {review ? (
        <section className="wb-card" data-testid="wb-review-section">
          <header className="wb-card-head">
            <span className="wb-card-title">
              <Sparkles size={14} aria-hidden="true" />
              <span>{workbenchText.reviewSectionTitle}</span>
            </span>
            <span className="wb-card-meta">{workbenchText.reviewRev(review.rev)}</span>
          </header>
          <div className="wb-review-meta">
            <span className={`wb-verdict-chip is-${review.verdict}`}>
              {workbenchText.reviewVerdicts[review.verdict]}
            </span>
            <span className="wb-micro-pill">{workbenchText.reviewFindings(review.findingsCount)}</span>
            {review.dropped > 0 ? (
              <span className="wb-micro-pill">{workbenchText.reviewDropped(review.dropped)}</span>
            ) : null}
            {review.preExisting > 0 ? (
              <span className="wb-micro-pill">
                {workbenchText.reviewPreExisting(review.preExisting)}
              </span>
            ) : null}
            {review.timeout ? (
              <span className="wb-micro-pill is-warn">{workbenchText.reviewTimeout}</span>
            ) : null}
          </div>
          {review.rawPath ? (
            <div className="wb-card-actions">
              <button
                type="button"
                className="ghost small"
                onClick={() =>
                  void openPlanningFile(workspaceId, review.rawPath as string).then(setOpenError)
                }
              >
                <FileText size={12} aria-hidden="true" />
                <span>{workbenchText.reviewOpenRaw}</span>
              </button>
            </div>
          ) : null}
          {openError ? <p className="error-text">{openError}</p> : null}
        </section>
      ) : null}

      {submission ? (
        <section className="wb-card" data-testid="wb-submit-section">
          <header className="wb-card-head">
            <span className="wb-card-title">
              <CheckCircle2 size={14} aria-hidden="true" />
              <span>{workbenchText.submitSectionTitle}</span>
            </span>
            <span className={`wb-status-chip is-submit-${submission.status}`}>
              {submission.status === "accepted"
                ? workbenchText.submitAccepted
                : submission.status === "rejected"
                  ? workbenchText.submitRejected
                  : workbenchText.submitPending}
            </span>
          </header>
          {submission.verified !== undefined ? (
            <p className="wb-card-note">
              {workbenchText.submitCounts(
                submission.verified,
                submission.unverified ?? 0,
                submission.specSilent ?? 0,
                submission.blocked ?? 0,
              )}
            </p>
          ) : null}
          {submission.summary ? <p className="wb-submit-summary">{submission.summary}</p> : null}
        </section>
      ) : null}
    </div>
  );
}

function ChecksSection({ checks }: { checks: readonly VerificationCheckView[] }) {
  return (
    <section className="wb-card" data-testid="wb-checks-section">
      <header className="wb-card-head">
        <span className="wb-card-title">
          <ShieldCheck size={14} aria-hidden="true" />
          <span>{workbenchText.checksSectionTitle}</span>
        </span>
        <span className="wb-card-meta">{checks.length}</span>
      </header>
      {checks.length === 0 ? (
        <p className="muted wb-card-empty">{workbenchText.checksEmpty}</p>
      ) : (
        <ul className="wb-check-list">
          {checks.map((entry) => (
            <li key={entry.toolCallId} className={`wb-check-row is-${entry.status}`}>
              <div className="wb-check-head">
                <span className={`wb-check-badge is-${entry.status}`}>
                  {workbenchText.checkStatus[entry.status]}
                </span>
                <code className="wb-check-cmd" title={entry.command}>
                  {entry.command}
                </code>
                {entry.exitCode !== null ? (
                  <span className="wb-check-exit">
                    {workbenchText.checkExitCode(entry.exitCode)}
                  </span>
                ) : null}
              </div>
              {entry.masked ? (
                <p className="muted wb-check-hint">{workbenchText.checkMaskedHint}</p>
              ) : null}
              {entry.outputPreview ? (
                <details className="wb-check-output">
                  <summary>{entry.tool}</summary>
                  <pre>{entry.outputPreview}</pre>
                </details>
              ) : null}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function ChangedFilesSection({
  workspaceId,
  sessionId,
  changedFiles,
  staleFiles,
}: {
  workspaceId: string;
  sessionId: string;
  changedFiles: readonly string[];
  staleFiles: readonly string[];
}) {
  const staleSet = new Set(staleFiles);
  return (
    <section className="wb-card" data-testid="wb-changed-files">
      <header className="wb-card-head">
        <span className="wb-card-title">
          <FileCode2 size={14} aria-hidden="true" />
          <span>{workbenchText.changedFilesTitle}</span>
        </span>
        <span className="wb-card-meta">{changedFiles.length}</span>
      </header>

      {staleFiles.length > 0 ? (
        <div className="wb-inline-warn" role="status">
          <AlertTriangle size={13} aria-hidden="true" />
          <span>{workbenchText.staleFilesWarning(staleFiles.length)}</span>
        </div>
      ) : null}

      {changedFiles.length === 0 ? (
        <p className="muted wb-card-empty">{workbenchText.changedFilesEmpty}</p>
      ) : (
        <>
          <ul className="wb-file-list">
            {changedFiles.map((path) => (
              <li key={path} className="wb-file-row">
                <button
                  type="button"
                  className="wb-file-link"
                  title={path}
                  onClick={() => void openPlanningFile(workspaceId, path)}
                >
                  <span className="file-path">{path}</span>
                </button>
                {staleSet.has(path) ? (
                  <span className="wb-micro-pill is-warn">{workbenchText.staleBadge}</span>
                ) : null}
              </li>
            ))}
          </ul>
          <div className="wb-card-actions">
            <button
              type="button"
              className="ghost small"
              onClick={() =>
                useUiStore.getState().openReview({ workspaceId, sessionId })
              }
            >
              {workbenchText.openReviewButton}
            </button>
          </div>
        </>
      )}
    </section>
  );
}

export function WorkbenchRightPane({
  workspaceId,
  sessionId,
}: {
  workspaceId: string;
  sessionId: string;
}) {
  const session = useSessionStore((state) => state.sessions[sessionId]);
  const models = useCatalogStore((state) => state.models);
  const [tab, setTab] = useState<RightTab>("overview");
  const [goalExpanded, setGoalExpanded] = useState(false);
  const [planBusy, setPlanBusy] = useState(false);
  const [planError, setPlanError] = useState<string | undefined>(undefined);
  const [executedPlanIds, setExecutedPlanIds] = useState<string[]>([]);
  const submittingPlan = useRef(false);

  const mode = composerMode(session);
  const streaming = session?.currentTurnId !== undefined;
  const activity = describeAgentActivity(session);
  const dot = agentDot(activity);
  const busy = isAgentBusy(activity);

  const telemetry = useMemo(
    () => deriveSessionTelemetry(session, mode),
    [session, mode],
  );

  const model = session?.modelRef;
  const modelEntry =
    model === undefined
      ? undefined
      : models.find(
          (candidate) =>
            candidate.provider_id === model.provider_id &&
            candidate.model_id === model.model_id,
        );
  const latest = latestUsage(session);
  const safety = safetyCounts(session);
  const contextPercent = contextUsagePercent(latest, modelEntry?.context_window);
  const thresholds = autonomousThresholds(modelEntry?.context_window);

  const plans = session?.plans.map((entry) => entry.proposal) ?? [];
  const executedSet = new Set([...(session?.executedPlans ?? []), ...executedPlanIds]);

  const todoDone = telemetry.checklist.filter((item) => item.status === "completed").length;
  const todoTotal = telemetry.checklist.length;
  const specTasks = session?.spec?.update.tasks ?? [];
  const specDisplayTotal =
    telemetry.specTotalCount > 0 ? telemetry.specTotalCount : specTasks.length;
  const specDisplayDone =
    telemetry.specTotalCount > 0
      ? telemetry.specCoveredCount
      : specTasks.filter((task) => task.status === "done").length;

  async function runPlan(plan: PlanProposal, place: PlanExecutePlace) {
    if (submittingPlan.current || (streaming && place === "here") || executedSet.has(plan.plan_id)) {
      return;
    }
    submittingPlan.current = true;
    setPlanBusy(true);
    setPlanError(undefined);
    try {
      const failure = await executePlan(
        activeHost(),
        {
          session_id: sessionId,
          target: { kind: "plan", id: plan.plan_id },
          place,
        },
        workspaceId,
        plan.title,
      );
      if (failure) setPlanError(failure);
      else setExecutedPlanIds((prev) => [...prev, plan.plan_id]);
    } catch {
      setPlanError(vi.planning.executeFailed);
    } finally {
      submittingPlan.current = false;
      setPlanBusy(false);
    }
  }

  const goalLong = (telemetry.goal?.text.length ?? 0) > 160 || (telemetry.goal?.text.includes("\n") ?? false);

  return (
    <aside
      className="wb-right"
      data-testid="wb-right-pane"
      aria-label={workbenchText.rightAriaLabel}
    >
      <div className="wb-right-pinned">
        <section className="wb-goal-card" data-testid="wb-goal-card">
          <div className="wb-goal-head">
            <span className="wb-section-kicker">
              <Target size={12} aria-hidden="true" />
              <span>{workbenchText.goalTitle}</span>
            </span>
            <span className={`wb-live-pill${busy ? " is-busy" : ""}`}>
              <span className={`session-status-dot session-status-${dot}`} aria-hidden="true" />
              <span>{activity.label}</span>
            </span>
          </div>

          {telemetry.goal ? (
            <>
              <p className={`wb-goal-text${goalLong && !goalExpanded ? " is-clamped" : ""}`}>
                {telemetry.goal.text}
              </p>
              <div className="wb-goal-foot">
                {telemetry.goal.attachments.length > 0 ? (
                  <span className="wb-micro-pill">
                    {workbenchText.goalFilesAttached(telemetry.goal.attachments.length)}
                  </span>
                ) : null}
                {goalLong ? (
                  <button
                    type="button"
                    className="ghost small wb-goal-toggle"
                    onClick={() => setGoalExpanded((value) => !value)}
                  >
                    {goalExpanded ? workbenchText.goalCollapse : workbenchText.goalExpand}
                  </button>
                ) : null}
              </div>
            </>
          ) : (
            <p className="muted wb-goal-empty">{workbenchText.goalEmpty}</p>
          )}
        </section>

        {telemetry.hasWorkflowActivity ? <PhaseStepper current={telemetry.phase} /> : null}

        <div className="wb-kpi-grid" data-testid="wb-kpi-grid">
          <button
            type="button"
            className={`wb-kpi-tile${tab === "spec" ? " is-selected" : ""}`}
            onClick={() => setTab("spec")}
          >
            <span className="wb-kpi-label">{workbenchText.kpiSpec}</span>
            <strong className="wb-kpi-value">{`${specDisplayDone}/${specDisplayTotal}`}</strong>
          </button>

          <button
            type="button"
            className={`wb-kpi-tile${tab === "checks" ? " is-selected" : ""}`}
            onClick={() => setTab("checks")}
          >
            <span className="wb-kpi-label">{workbenchText.kpiTodo}</span>
            <strong className="wb-kpi-value">{`${todoDone}/${todoTotal}`}</strong>
          </button>

          <button
            type="button"
            className={`wb-kpi-tile${telemetry.failChecksCount > 0 ? " is-warn" : ""}`}
            onClick={() => setTab("checks")}
          >
            <span className="wb-kpi-label">{workbenchText.kpiChecks}</span>
            <strong className="wb-kpi-value">
              {`${telemetry.passChecksCount}/${telemetry.checks.length}`}
            </strong>
          </button>

          <button
            type="button"
            className={`wb-kpi-tile${telemetry.staleFiles.length > 0 ? " is-warn" : ""}`}
            onClick={() => setTab("checks")}
            title={
              telemetry.staleFiles.length > 0
                ? workbenchText.kpiStaleBadge(telemetry.staleFiles.length)
                : undefined
            }
          >
            <span className="wb-kpi-label">{workbenchText.kpiChanged}</span>
            <strong className="wb-kpi-value">{telemetry.changedFiles.length}</strong>
          </button>
        </div>

        <div className="wb-right-tabs" role="tablist" aria-label={workbenchText.rightTabsLabel}>
          <button
            type="button"
            role="tab"
            aria-selected={tab === "overview"}
            className={`wb-right-tab${tab === "overview" ? " is-active" : ""}`}
            data-testid="wb-right-tab-overview"
            onClick={() => setTab("overview")}
          >
            <span>{workbenchText.rightTabOverview}</span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab === "spec"}
            className={`wb-right-tab${tab === "spec" ? " is-active" : ""}`}
            data-testid="wb-right-tab-spec"
            onClick={() => setTab("spec")}
          >
            <span>{workbenchText.rightTabSpec}</span>
            {specDisplayTotal > 0 ? <span className="wb-tab-badge">{specDisplayTotal}</span> : null}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab === "checks"}
            className={`wb-right-tab${tab === "checks" ? " is-active" : ""}`}
            data-testid="wb-right-tab-checks"
            onClick={() => setTab("checks")}
          >
            <span>{workbenchText.rightTabChecks}</span>
            {telemetry.staleFiles.length > 0 ? (
              <span className="wb-tab-badge is-warn">{telemetry.staleFiles.length}</span>
            ) : null}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab === "metrics"}
            className={`wb-right-tab${tab === "metrics" ? " is-active" : ""}`}
            data-testid="wb-right-tab-metrics"
            onClick={() => setTab("metrics")}
          >
            <span>{workbenchText.rightTabMetrics}</span>
          </button>
        </div>
      </div>

      <div className="wb-right-scroll">
        {tab === "overview" ? (
          <div className="wb-stack">
            <ChecklistSection items={telemetry.checklist} compact />

            {telemetry.specTotalCount > 0 || !session?.spec ? (
              <AutonomousSpecCard
                rows={telemetry.specRows}
                totalCount={telemetry.specTotalCount}
                coveredCount={telemetry.specCoveredCount}
                openIds={telemetry.specOpenIds}
                truncated={telemetry.specTruncated}
                detailed={false}
              />
            ) : null}

            {session?.spec ? (
              <SpecPanel
                key={session.spec.update.spec_id}
                workspaceId={workspaceId}
                sessionId={sessionId}
                spec={session.spec.update}
                running={streaming}
              />
            ) : null}

            {plans.length > 0 ? (
              <section className="wb-card">
                <header className="wb-card-head">
                  <span className="wb-card-title">
                    <FileText size={14} aria-hidden="true" />
                    <span>{workbenchText.plansSectionTitle}</span>
                  </span>
                </header>
                <ProposedPlans
                  plans={plans.slice(0, 1)}
                  executed={executedSet}
                  disabled={planBusy}
                  running={streaming}
                  onOpen={(path) => void openPlanningFile(workspaceId, path).then(setPlanError)}
                  onExecute={(plan, place) => void runPlan(plan, place)}
                />
                {planError ? <p className="error-text">{planError}</p> : null}
              </section>
            ) : null}

            {telemetry.scratchpad ? (
              <section className="wb-card" data-testid="wb-scratchpad-section">
                <header className="wb-card-head">
                  <span className="wb-card-title">
                    <NotebookPen size={14} aria-hidden="true" />
                    <span>{workbenchText.scratchpadTitle}</span>
                  </span>
                </header>
                <pre className="wb-scratchpad-body">{telemetry.scratchpad.text}</pre>
                {telemetry.scratchpad.truncated ? (
                  <p className="muted wb-card-note">{workbenchText.scratchpadTruncated}</p>
                ) : null}
              </section>
            ) : null}

            <ReviewAndSubmitSection
              workspaceId={workspaceId}
              review={telemetry.review}
              submission={telemetry.submission}
            />
          </div>
        ) : null}

        {tab === "spec" ? (
          <div className="wb-stack">
            <AutonomousSpecCard
              rows={telemetry.specRows}
              totalCount={telemetry.specTotalCount}
              coveredCount={telemetry.specCoveredCount}
              openIds={telemetry.specOpenIds}
              truncated={telemetry.specTruncated}
              detailed
            />
            {session?.spec ? (
              <SpecPanel
                key={session.spec.update.spec_id}
                workspaceId={workspaceId}
                sessionId={sessionId}
                spec={session.spec.update}
                running={streaming}
              />
            ) : null}
            {plans.length > 0 ? (
              <section className="wb-card">
                <header className="wb-card-head">
                  <span className="wb-card-title">
                    <FileText size={14} aria-hidden="true" />
                    <span>{workbenchText.plansSectionTitle}</span>
                  </span>
                </header>
                <ProposedPlans
                  plans={plans}
                  executed={executedSet}
                  disabled={planBusy}
                  running={streaming}
                  onOpen={(path) => void openPlanningFile(workspaceId, path).then(setPlanError)}
                  onExecute={(plan, place) => void runPlan(plan, place)}
                />
                {planError ? <p className="error-text">{planError}</p> : null}
              </section>
            ) : null}
            <ReviewAndSubmitSection
              workspaceId={workspaceId}
              review={telemetry.review}
              submission={telemetry.submission}
            />
          </div>
        ) : null}

        {tab === "checks" ? (
          <div className="wb-stack">
            <ChecklistSection items={telemetry.checklist} />
            <ChecksSection checks={telemetry.checks} />
            <ChangedFilesSection
              workspaceId={workspaceId}
              sessionId={sessionId}
              changedFiles={telemetry.changedFiles}
              staleFiles={telemetry.staleFiles}
            />
          </div>
        ) : null}

        {tab === "metrics" ? (
          <div className="wb-stack">
            <section className="wb-card" data-testid="wb-metrics-model">
              <header className="wb-card-head">
                <span className="wb-card-title">
                  <Cpu size={14} aria-hidden="true" />
                  <span>{workbenchText.metricsModelTitle}</span>
                </span>
              </header>
              <dl className="wb-kv-grid">
                <div>
                  <dt>{workbenchText.metricsModelLabel}</dt>
                  <dd title={model ? modelFullName(model) : undefined}>
                    {model ? shortModelName(model.model_id) : vi.status.noModel}
                  </dd>
                </div>
                <div>
                  <dt>{workbenchText.metricsModeLabel}</dt>
                  <dd>{mode ? vi.planning.modeNames[mode] : "—"}</dd>
                </div>
                <div>
                  <dt>{workbenchText.metricsTurnsLabel}</dt>
                  <dd>{session?.turns.length ?? 0}</dd>
                </div>
                <div>
                  <dt>{workbenchText.metricsCallsLabel}</dt>
                  <dd>{telemetry.sessionTokens.calls}</dd>
                </div>
                <div>
                  <dt>{vi.safety.allow}</dt>
                  <dd>{safety.allow}</dd>
                </div>
                <div>
                  <dt>{vi.safety.block}</dt>
                  <dd>{safety.block}</dd>
                </div>
              </dl>
              {telemetry.latestRouting ? (
                <p
                  className="muted wb-card-note"
                  title={routingTooltip(
                    telemetry.latestRouting,
                    modelFullName(telemetry.latestRouting.chosen),
                  )}
                >
                  {`${workbenchText.metricsRoutingLabel}: ${shortModelName(
                    telemetry.latestRouting.chosen.model_id,
                  )} (${vi.chat.routing.latency(Number(telemetry.latestRouting.latency_ms))})`}
                </p>
              ) : null}
            </section>

            <section className="wb-card" data-testid="wb-metrics-context">
              <header className="wb-card-head">
                <span className="wb-card-title">
                  <Gauge size={14} aria-hidden="true" />
                  <span>{workbenchText.metricsContextTitle}</span>
                </span>
                <span className="wb-card-meta">
                  {contextPercent === null
                    ? vi.info.contextUnknown
                    : vi.info.contextPercent(contextPercent)}
                </span>
              </header>
              <div
                className="context-meter"
                role="meter"
                aria-label={workbenchText.metricsContextMeter}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={contextPercent ?? 0}
              >
                <span style={{ width: `${Math.min(100, contextPercent ?? 0)}%` }} />
              </div>
              {mode === "autonomous" ? (
                <p className="muted wb-card-note">
                  {workbenchText.metricsAutonomousBudget(
                    formatTokenCount(thresholds.prepare),
                    formatTokenCount(thresholds.compact),
                    formatTokenCount(thresholds.hard),
                  )}
                </p>
              ) : null}

              <h5 className="wb-subhead">{workbenchText.metricsLatestTokens}</h5>
              <dl className="wb-kv-grid">
                <div>
                  <dt>{workbenchText.metricsInput}</dt>
                  <dd>{latest ? formatTokenCount(Number(latest.input_tokens)) : "—"}</dd>
                </div>
                <div>
                  <dt>{workbenchText.metricsOutput}</dt>
                  <dd>{latest ? formatTokenCount(Number(latest.output_tokens)) : "—"}</dd>
                </div>
                <div>
                  <dt>{workbenchText.metricsReasoning}</dt>
                  <dd>{latest ? formatTokenCount(Number(latest.reasoning_tokens)) : "—"}</dd>
                </div>
                <div>
                  <dt>{workbenchText.metricsCache}</dt>
                  <dd>{latest ? formatTokenCount(Number(latest.cache_tokens)) : "—"}</dd>
                </div>
              </dl>

              <h5 className="wb-subhead">{workbenchText.metricsSessionTokens}</h5>
              <dl className="wb-kv-grid">
                <div>
                  <dt>{workbenchText.metricsInput}</dt>
                  <dd>{formatTokenCount(telemetry.sessionTokens.input)}</dd>
                </div>
                <div>
                  <dt>{workbenchText.metricsOutput}</dt>
                  <dd>{formatTokenCount(telemetry.sessionTokens.output)}</dd>
                </div>
                <div>
                  <dt>{workbenchText.metricsReasoning}</dt>
                  <dd>{formatTokenCount(telemetry.sessionTokens.reasoning)}</dd>
                </div>
                <div>
                  <dt>{workbenchText.metricsCache}</dt>
                  <dd>{formatTokenCount(telemetry.sessionTokens.cache)}</dd>
                </div>
              </dl>
            </section>

            <section className="wb-card" data-testid="wb-metrics-subagents">
              <header className="wb-card-head">
                <span className="wb-card-title">
                  <Bot size={14} aria-hidden="true" />
                  <span>{workbenchText.metricsSubagentsTitle}</span>
                </span>
                <span className="wb-card-meta">{telemetry.subagents.length}</span>
              </header>
              {telemetry.subagents.length === 0 ? (
                <p className="muted wb-card-empty">{workbenchText.metricsSubagentsEmpty}</p>
              ) : (
                <div className="wb-stack">
                  {telemetry.subagents.map((subagent) => (
                    <SubagentCard
                      key={subagent.childSessionId}
                      subagent={subagent}
                      workspaceId={workspaceId}
                      modelRef={model}
                    />
                  ))}
                </div>
              )}
            </section>

            <section className="wb-card">
              <header className="wb-card-head">
                <span className="wb-card-title">
                  <Clock size={14} aria-hidden="true" />
                  <span>{workbenchText.metricsHooksTitle}</span>
                </span>
              </header>
              <p className="muted wb-card-note">
                {workbenchText.metricsHooksCount(telemetry.hookCount, telemetry.rewindCount)}
              </p>
            </section>
          </div>
        ) : null}
      </div>
    </aside>
  );
}
