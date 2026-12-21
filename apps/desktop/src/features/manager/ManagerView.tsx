import { useEffect, useMemo, useRef, useState, type RefObject } from "react";
import type { ApprovalEntry, ManagerSummaryResult, RunState, RunSummary, Schedule } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { useManagerStore } from "../../state/managerStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { Select, type SelectOption, type SelectTone } from "../../ui/Select";
import { ModalDialog } from "../extensions/ModalDialog";
import { AttentionSection } from "../attention/AttentionSection";
import { isOrchApproval } from "../attention/attentionModel";
import { OrchestrationSection } from "../orchestration/OrchestrationSection";
import { WorktreeSection } from "../worktrees/WorktreeSection";
import { changeSchedule, rpcError } from "./managerActions";
import { focusManagerRow, LoadState, managerTime, noParams, useManagerQuery } from "./managerQuery";
import { ApprovalContext, RunDetails, RunStateText } from "./RunDetails";
import { ScheduleEditor, ScheduleWarning } from "./ScheduleEditor";

const strings = vi.manager;
const runStates = Object.keys(strings.states) as RunState[];
const runStateTone: Record<RunState, SelectTone> = {
  queued: "muted",
  running: "accent",
  needs_approval: "warn",
  done: "success",
  failed: "danger",
  cancelled: "muted",
  interrupted: "warn",
};
const stateFilterOptions: SelectOption<RunState | "">[] = [
  { value: "", label: strings.allStates },
  ...runStates.map((state) => ({
    value: state,
    label: strings.states[state],
    tone: runStateTone[state],
  })),
];
const summaryStates = ["running", "queued", "needs_approval", "failed"] as const;

export function SummaryStrip({ summary, error, retry }: {
  summary?: ManagerSummaryResult; error: boolean; retry: () => void;
}) {
  return (
    <section aria-label={strings.overview} aria-live="polite">
      <h3>{strings.overview}</h3>
      {!summary || error ? <LoadState label={strings.overview} error={error ? "internal" : undefined} reload={retry} /> : (
        <>
          <dl className="manager-summary">
            {summaryStates.map((state) => (
              <div key={state}><dt>{strings.states[state]}</dt><dd>{summary.counts_by_state[state] ?? 0}</dd></div>
            ))}
          </dl>
          <p>{strings.nextDue} · {summary.next_due_at_ms === undefined ? strings.noDue : managerTime(summary.next_due_at_ms)}</p>
          <p>{summary.background_budget
            ? `${strings.background.budget} · ${strings.background.spent(summary.background_budget.spent_usd, summary.background_budget.limit_usd)}`
            : strings.noBudget}</p>
        </>
      )}
    </section>
  );
}

export function RunList({ runs, scheduleName, workspaceName, onOpen }: {
  runs: RunSummary[];
  scheduleName: (id: string) => string;
  workspaceName: (id: string) => string;
  onOpen: (runId: string) => void;
}) {
  return (
    <ul className="manager-list" aria-label={strings.runs} onKeyDown={focusManagerRow}>
      {runs.map((run) => (
        <li key={run.id}>
          <button type="button" data-manager-row className="ghost manager-row"
            aria-label={strings.openRun(scheduleName(run.schedule_id), strings.states[run.state], run.id)}
            onClick={() => onOpen(run.id)}>
            <strong>{scheduleName(run.schedule_id)}</strong>
            <span>{workspaceName(run.workspace_id)}</span>
            <RunStateText run={run} />
            <span>{strings.usage(run.turns_used, run.tokens_used, run.spent_usd)}</span>
          </button>
        </li>
      ))}
    </ul>
  );
}

export function ApprovalRow({ approval, title, disabled, onDecide, onOpen }: {
  approval: ApprovalEntry; title: string; disabled: boolean;
  onDecide: (decision: "allow" | "deny") => void; onOpen: () => void;
}) {
  const since = new Date(approval.since_at_ms);
  return (
    <li>
      <strong>{title}</strong>
      <p><time dateTime={since.toISOString()}>{managerTime(approval.since_at_ms)}</time></p>
      <ApprovalContext approval={approval} />
      <button type="button" className="small" onClick={onOpen}>{strings.viewRun}</button>
      <p className="muted">{strings.allowHint} {strings.denyHint}</p>
      <div className="manager-actions">
        <button type="button" className="small primary" disabled={disabled} onClick={() => onDecide("allow")}>{strings.allow}</button>
        <button type="button" className="small" disabled={disabled} onClick={() => onDecide("deny")}>{strings.deny}</button>
      </div>
    </li>
  );
}

function ApprovalsInbox({ host, scheduleName, heading, onOpen, onChange }: {
  host: HostClient;
  scheduleName: (id: string) => string;
  heading: RefObject<HTMLHeadingElement | null>;
  onOpen: (runId: string) => void; onChange: () => void;
}) {
  const revision = useManagerStore((state) => state.approvalsRevision);
  const query = useManagerQuery(host, "approvals/list", noParams, revision);
  const [pending, setPending] = useState<string[]>([]);
  const [decided, setDecided] = useState<Record<string, string>>({});
  const [stale, setStale] = useState<Record<string, string>>({});
  const [message, setMessage] = useState<{ text: string; error: boolean }>();
  const entries = query.data?.approvals.filter(
    (approval) => !isOrchApproval(approval) && decided[approval.run_id] !== approval.action_key,
  );

  async function decide(approval: ApprovalEntry, decision: "allow" | "deny") {
    const { run_id, action_key } = approval;
    if (decided[run_id] === action_key || stale[run_id] === action_key || pending.includes(run_id)) return;
    setPending((current) => [...current, run_id]);
    setMessage(undefined);
    try {
      const result = await useManagerStore.getState().decide(host, approval, decision);
      if (!result) return;
      setDecided((current) => ({ ...current, [run_id]: action_key }));
      setMessage({ text: decision === "allow" ? strings.approved : strings.denied, error: false });
      query.reload();
      onChange();
    } catch (error) {
      if (rpcError(error)?.code === "run_state_conflict") {
        setStale((current) => ({ ...current, [run_id]: action_key }));
      } else {
        setMessage({ text: strings.actionFailed, error: true });
      }
    } finally {
      setPending((current) => current.filter((id) => id !== run_id));
    }
  }

  return (
    <section aria-label={strings.approvals}>
      <h3 ref={heading} tabIndex={-1}>{strings.approvals}</h3>
      {message ? <p className={message.error ? "error-text" : undefined} role={message.error ? "alert" : "status"}>{message.text}</p> : null}
      {entries?.some((approval) => stale[approval.run_id] === approval.action_key) ? (
        <div>
          <p role="alert" className="error-text">{strings.approvalStale}</p>
          <button type="button" className="small" onClick={query.reload}>{strings.reloadApprovals}</button>
        </div>
      ) : null}
      {!entries ? <LoadState label={strings.approvals} error={query.error} reload={query.reload} /> :
        entries.length ? (
          <ul className="manager-list">
            {entries.map((approval) => (
              <ApprovalRow key={approval.run_id} approval={approval}
                title={approval.schedule_id ? `${scheduleName(approval.schedule_id)} · ${approval.run_id}` : approval.run_id}
                disabled={pending.includes(approval.run_id) || stale[approval.run_id] === approval.action_key}
                onDecide={(decision) => void decide(approval, decision)} onOpen={() => onOpen(approval.run_id)} />
            ))}
          </ul>
        ) : <p className="muted">{strings.emptyApprovals}</p>}
    </section>
  );
}

export function RemoveScheduleDialog({ name, busy, error, close, confirm }: {
  name: string; busy: boolean; error?: string; close: () => void; confirm: () => void;
}) {
  const safe = useRef<HTMLButtonElement>(null);
  return (
    <ModalDialog title={strings.remove} busy={busy} onClose={close} initialFocusRef={safe}
      className="ext-dialog manager-dialog">
      <p>{strings.confirmRemove(name)}</p>
      {error ? <p className="error-text" role="alert">{error}</p> : null}
      <div className="ext-dialog-actions">
        <button type="button" ref={safe} disabled={busy} onClick={close}>{vi.chat.cancel}</button>
        <button type="button" className="danger" disabled={busy} onClick={confirm}>{strings.remove}</button>
      </div>
    </ModalDialog>
  );
}

export function ManagerView({ host }: { host: HostClient }) {
  const summary = useManagerStore((state) => state.summary);
  const summaryFailed = useManagerStore((state) => state.summaryFailed);
  const scheduleRevision = useManagerStore((state) => state.scheduleRevision);
  const runs = useManagerStore((state) => state.runs);
  const runsFailed = useManagerStore((state) => state.runsFailed);
  const destination = useManagerStore((state) => state.destination);
  const recent = useWorkspaceStore((state) => state.recent);
  const workspaces = useWorkspaceStore((state) => state.workspaces);
  const [stateFilter, setStateFilter] = useState<RunState | "">("");
  const [scheduleFilter, setScheduleFilter] = useState("");
  const [runId, setRunId] = useState<string>();
  const [editor, setEditor] = useState<{ schedule?: Schedule }>();
  const [remove, setRemove] = useState<Schedule>();
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const [actionError, setActionError] = useState<string>();
  const approvalsHeading = useRef<HTMLHeadingElement>(null);
  const attentionHeading = useRef<HTMLHeadingElement>(null);
  const managerRoot = useRef<HTMLDivElement>(null);
  const detailHeading = useRef<HTMLHeadingElement>(null);
  const runOpener = useRef<HTMLElement | null>(null);
  const params = useMemo(() => ({
    state: stateFilter || undefined, schedule_id: scheduleFilter || undefined,
  }), [stateFilter, scheduleFilter]);
  const schedules = useManagerQuery(host, "schedule/list", noParams, scheduleRevision);

  useEffect(() => { void useManagerStore.getState().refreshSummary(host); }, [host]);
  useEffect(() => { void useManagerStore.getState().refreshRuns(host, params); }, [host, params]);
  useEffect(() => {
    if (destination?.target === "approvals") approvalsHeading.current?.focus();
    if (destination?.target === "attention") attentionHeading.current?.focus();
    if (destination?.target === "manager") managerRoot.current?.focus();
  }, [destination]);
  useEffect(() => { if (runId) detailHeading.current?.focus(); }, [runId]);

  function openRun(id: string) {
    if (runId === undefined && document.activeElement instanceof HTMLElement) {
      runOpener.current = document.activeElement;
    }
    setRunId(id);
  }

  function scheduleName(id: string) {
    return schedules.data?.schedules.find((schedule) => schedule.id === id)?.name ?? id;
  }

  function refreshRuns() {
    void useManagerStore.getState().refreshRuns(host);
    void useManagerStore.getState().refreshSummary(host);
  }

  async function mutate(schedule: Schedule, action: "pause" | "run" | "remove") {
    const schedule_id = schedule.id;
    if (!schedule_id || pending.current) return;
    pending.current = true;
    setBusy(true);
    setActionError(undefined);
    try {
      const result = await changeSchedule(host, { id: schedule_id, paused: schedule.paused }, action, () => {
        schedules.reload();
        refreshRuns();
      });
      if (result) openRun(result.run_id);
      if (action === "remove") {
        if (scheduleFilter === schedule_id) setScheduleFilter("");
        setRemove(undefined);
      }
    } catch (error) {
      setActionError(rpcError(error)?.code === "run_state_conflict" ? strings.stateConflict : strings.actionFailed);
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  return (
    <div className="manager-view" ref={managerRoot} tabIndex={-1}>
      <SummaryStrip summary={summary} error={summaryFailed} retry={() => void useManagerStore.getState().refreshSummary(host)} />
      <AttentionSection host={host} heading={attentionHeading} />
      <ApprovalsInbox host={host} scheduleName={scheduleName} heading={approvalsHeading} onOpen={openRun} onChange={refreshRuns} />
      {runId ? (
        <section aria-label={strings.viewRun}>
          <h3 ref={detailHeading} tabIndex={-1}>{strings.viewRun}</h3>
          <button type="button" className="small" onClick={() => {
            setRunId(undefined);
            if (runOpener.current?.isConnected) runOpener.current.focus();
            else managerRoot.current?.focus();
          }}>{strings.close}</button>
          <RunDetails key={runId} host={host} id={runId} scheduleName={scheduleName} onChange={refreshRuns} />
        </section>
      ) : null}
      <section aria-label={strings.runs}>
        <h3>{strings.runs}</h3>
        <div className="manager-field">
          <Select<RunState | "">
            aria-label={strings.filterState}
            value={stateFilter}
            options={stateFilterOptions}
            onChange={setStateFilter}
          />
          <Select
            aria-label={strings.filterSchedule}
            value={scheduleFilter}
            options={[
              { value: "", label: strings.allSchedules },
              ...(scheduleFilter && !schedules.data?.schedules.some((schedule) => schedule.id === scheduleFilter)
                ? [{ value: scheduleFilter, label: scheduleFilter }]
                : []),
              ...(schedules.data?.schedules ?? [])
                .filter((schedule): schedule is Schedule & { id: string } => Boolean(schedule.id))
                .map((schedule) => ({ value: schedule.id, label: schedule.name })),
            ]}
            onChange={setScheduleFilter}
          />
        </div>
        {!runs ? <LoadState label={strings.runs} error={runsFailed ? "internal" : undefined}
          reload={() => void useManagerStore.getState().refreshRuns(host)} /> :
          runs.length ? (
            <RunList runs={runs} scheduleName={scheduleName} onOpen={openRun}
              workspaceName={(id) => workspaces[id]?.name ?? recent.find((item) => item.workspace_id === id)?.name ?? id} />
          ) : (
            <div>
              <p className="muted">{stateFilter || scheduleFilter ? strings.noMatchingRuns : strings.emptyRuns}</p>
              {!stateFilter && !scheduleFilter ? (
                <button type="button" className="small" onClick={() => setEditor({})}>
                  {schedules.data?.schedules.length ? strings.newSchedule : strings.firstSchedule}
                </button>
              ) : null}
            </div>
          )}
      </section>
      <OrchestrationSection host={host} />
      <WorktreeSection host={host} onOpenRun={openRun} />
      <section aria-label={strings.schedules}>
        <h3>{strings.schedules}</h3>
        <button type="button" className="small primary" onClick={() => setEditor({})}>
          {schedules.data?.schedules.length === 0 ? strings.firstSchedule : strings.newSchedule}
        </button>
        {actionError && !remove ? <p role="alert" className="error-text">{actionError}</p> : null}
        {!schedules.data ? <LoadState label={strings.schedules} error={schedules.error} reload={schedules.reload} /> :
          schedules.data.schedules.length === 0 ? <p className="muted">{strings.emptySchedules}</p> : (
            <ul className="manager-list" onKeyDown={focusManagerRow}>
              {schedules.data.schedules.map((schedule) => (
                <li key={schedule.id ?? schedule.name}>
                  <button type="button" data-manager-row className="ghost manager-row"
                    aria-label={`${strings.editSchedule} ${schedule.name}`} onClick={() => setEditor({ schedule })}>
                    <strong>{schedule.name}</strong>
                    {schedule.paused ? <span>{strings.paused}</span> : null}
                    {!schedule.enabled ? <span>{strings.disabled}</span> : null}
                    {schedule.next_run_at_ms !== undefined ? <span>{managerTime(schedule.next_run_at_ms)}</span> : null}
                  </button>
                  <ScheduleWarning warnings={schedule.warnings} />
                  <div className="manager-actions">
                    <button type="button" className="small" disabled={busy || !schedule.id}
                      onClick={() => void mutate(schedule, "run")}>{strings.runNow}</button>
                    <button type="button" className="small" disabled={busy || !schedule.id}
                      onClick={() => void mutate(schedule, "pause")}>{schedule.paused ? strings.resume : strings.pause}</button>
                    <button type="button" className="small" disabled={busy || !schedule.id} onClick={() => {
                      setActionError(undefined);
                      setRemove(schedule);
                    }}>{strings.remove}</button>
                  </div>
                </li>
              ))}
            </ul>
          )}
      </section>
      {editor ? <ScheduleEditor host={host} schedule={editor.schedule} close={() => setEditor(undefined)}
        onSave={() => { schedules.reload(); void useManagerStore.getState().refreshSummary(host); }} /> : null}
      {remove ? <RemoveScheduleDialog name={remove.name} busy={busy} error={actionError} close={() => setRemove(undefined)}
        confirm={() => void mutate(remove, "remove")} /> : null}
    </div>
  );
}
