import { AlertTriangle } from "lucide-react";
import { lazy, Suspense, useCallback, useMemo, useRef, useState } from "react";
import type { PendingApproval, RunDetail, SessionItem } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { useManagerStore } from "../../state/managerStore";
import { ChatPanel, HookRanRow } from "../chat/ChatPanel";
import { Markdown } from "../chat/Markdown";
import { ModalDialog } from "../extensions/ModalDialog";
import { CheckpointPanel } from "../planning/CheckpointPanel";
import { changeRun, rpcError, runActions } from "./managerActions";
import { LoadState, managerTime, useManagerQuery, useManagerRequest } from "./managerQuery";

const ReviewView = lazy(() => import("../review/ReviewView").then((module) => ({ default: module.ReviewView })));
const strings = vi.manager;

export function ApprovalContext({ approval }: { approval: Pick<PendingApproval, "category" | "reason" | "details"> }) {
  return (
    <div>
      <strong>{vi.permissions.categories[approval.category]}</strong>
      <p>{approval.reason}</p>
      {approval.details ? <p className="manager-details-text">{approval.details}</p> : null}
    </div>
  );
}

export function RunStateText({ run }: { run: Pick<RunDetail, "state" | "merge_state"> }) {
  return (
    <span className="manager-badges">
      <span className="manager-badge">{strings.states[run.state]}</span>
      {run.merge_state !== "none" ? <span className="manager-badge">
        {run.merge_state === "conflict" ? <AlertTriangle size={14} aria-hidden="true" /> : null}
        {strings.merge[run.merge_state]}
      </span> : null}
    </span>
  );
}

export function sessionSummary(items: SessionItem[], id?: string) {
  if (!id) return "";
  return items.map(({ update }) => {
    if (!("item_id" in update) || update.item_id !== id) return "";
    if (update.type === "agent_message_chunk") return update.text;
    if (update.type === "user_message") {
      return update.content.map((block) => block.type === "text" ? block.text : "").join("\n");
    }
    return "";
  }).join("");
}

export async function loadRunSession(host: HostClient, sessionId: string, summaryId?: string, signal?: AbortSignal) {
  const pages: SessionItem[][] = [];
  let before: number | undefined;
  for (;;) {
    signal?.throwIfAborted();
    const page = await host.call("session/load", { session_id: sessionId, limit: 500, before_seq: before });
    pages.push(page.items.filter(({ update }) =>
      (update.type === "hook_ran" && update.outcome === "skipped_unapproved")
      || (summaryId !== undefined && "item_id" in update && update.item_id === summaryId),
    ));
    if (!page.has_more_before) break;
    const first = page.items[0]?.seq;
    if (first === undefined || (before !== undefined && first >= before)) {
      throw new Error("session/load returned a non-advancing cursor");
    }
    before = first;
  }
  const items = pages.reverse().flat();
  return {
    summary: sessionSummary(items, summaryId),
    skippedHooks: items.flatMap(({ seq, update }) =>
      update.type === "hook_ran" && update.outcome === "skipped_unapproved" ? [{ seq, update }] : [],
    ),
  };
}

function RunSession({ host, workspaceId, sessionId, summaryId, revision }: {
  host: HostClient; workspaceId: string; sessionId: string; summaryId?: string; revision: number;
}) {
  const request = useCallback((signal: AbortSignal) => loadRunSession(host, sessionId, summaryId, signal),
    [host, sessionId, summaryId]);
  const query = useManagerRequest(request, revision);
  const [timeline, setTimeline] = useState(false);
  const summary = query.data?.summary;
  const skippedHooks = query.data?.skippedHooks ?? [];
  return (
    <section aria-label={strings.summary}>
      <h4>{strings.summary}</h4>
      {query.data ? (
        summary ? <Markdown text={summary} /> : <p className="muted">{strings.noSessionSummary}</p>
      ) : <LoadState label={strings.summary} error={query.error} reload={query.reload} />}
      {skippedHooks.length ? (
        <details>
          <summary>{strings.skippedHooks}</summary>
          {skippedHooks.map(({ seq, update }) => <HookRanRow key={seq} hook={update} />)}
        </details>
      ) : null}
      <button type="button" className="small" onClick={() => setTimeline(true)}>{strings.timeline}</button>
      {timeline ? (
        <ModalDialog title={strings.timeline} onClose={() => setTimeline(false)} className="ext-dialog manager-wide-dialog">
          <button type="button" onClick={() => setTimeline(false)}>{strings.close}</button>
          <div className="manager-timeline">
            <ChatPanel sessionId={sessionId} workspaceId={workspaceId} />
          </div>
        </ModalDialog>
      ) : null}
    </section>
  );
}

export function LeftoverWorktrees({ worktrees, scheduleLabel, onReview }: {
  worktrees: RunDetail["leftover_worktrees"];
  scheduleLabel: string;
  onReview: (id: string) => void;
}) {
  if (!worktrees) return null;
  const leftover = worktrees.filter((entry) => entry.state === "leftover");
  return (
    <section aria-label={strings.leftover}>
      <h4>{strings.leftover}</h4>
      {leftover.length ? (
        <ul className="manager-list">
          {leftover.map((entry) => (
            <li key={entry.worktree_id}>
              <code>{entry.path}</code>
              <p>{entry.run_id ? `${scheduleLabel} · ${entry.run_id}` : strings.noLinkedRun}</p>
              {entry.base_head_sha ? <p>{strings.baseHead} · <code>{entry.base_head_sha}</code></p> : null}
              {entry.changeset_id ? (
                <button type="button" className="small" onClick={() => onReview(entry.changeset_id!)}>{strings.changeset}</button>
              ) : null}
            </li>
          ))}
        </ul>
      ) : <p className="muted">{strings.leftoverEmpty}</p>}
    </section>
  );
}

export function RunActionButtons({ state, busy, onAction }: {
  state: RunDetail["state"]; busy: boolean; onAction: (action: "retry" | "cancel") => void;
}) {
  const actions = runActions(state);
  return (
    <>
      <div className="manager-actions">
        <button type="button" className="small" disabled={busy || !actions.retry}
          onClick={() => onAction("retry")}>{strings.retryRun}</button>
        <button type="button" className="small" disabled={busy || !actions.cancel}
          onClick={() => onAction("cancel")}>{strings.cancelRun}</button>
      </div>
      {actions.retry || state === "needs_approval" ? <p className="muted">{strings.retryHint}</p> : null}
      {!actions.retry && !actions.cancel ? <p className="muted">{strings.noRunActions}</p> : null}
    </>
  );
}

export function RunDetails({ host, id, scheduleName, onChange }: {
  host: HostClient; id: string; scheduleName: (id: string) => string; onChange: () => void;
}) {
  const revision = useManagerStore((state) => state.runRevision);
  const params = useMemo(() => ({ run_id: id }), [id]);
  const query = useManagerQuery(host, "run/get", params, revision);
  const [changeset, setChangeset] = useState<string>();
  const [message, setMessage] = useState<{ text: string; error: boolean }>();
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const run = query.data?.run;
  if (!run) return <LoadState label={strings.viewRun} error={query.error} reload={query.reload} />;
  const currentRun = run;
  const label = scheduleName(run.schedule_id);

  async function act(action: "retry" | "cancel") {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setMessage(undefined);
    try {
      const result = await changeRun(host, currentRun, action);
      if (result) {
        setMessage({ text: action === "retry" ? strings.retried : strings.cancelled, error: false });
        query.reload();
        onChange();
      }
    } catch (error) {
      const conflict = rpcError(error)?.code === "run_state_conflict";
      setMessage({ text: conflict ? strings.stateConflict : strings.actionFailed, error: true });
      query.reload();
      if (conflict) onChange();
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  return (
    <div className="manager-run-detail">
      <h3>{label}</h3>
      <RunStateText run={run} />
      <p>{strings.attempt(run.attempt)} · {strings.usage(run.turns_used, run.tokens_used, run.spent_usd)}</p>
      {run.started_at_ms !== undefined ? <p>{strings.started} · {managerTime(run.started_at_ms)}</p> : null}
      {run.finished_at_ms !== undefined ? <p>{strings.finished} · {managerTime(run.finished_at_ms)}</p> : null}
      {run.activity ? <p>{strings.activity[run.activity.phase]}{run.activity.current_tool ? ` · ${run.activity.current_tool}` : null}</p> : null}
      {run.isolation === "worktree" ? <p className="muted">{strings.worktreeHint}</p> : null}
      {run.stop_reason ? <p>{run.stop_reason}</p> : null}
      {run.error ? <p className="error-text" role="alert">{run.error}</p> : null}
      {run.state === "needs_approval" && run.pending_approval ? <ApprovalContext approval={run.pending_approval} /> : null}
      <RunActionButtons state={run.state} busy={busy} onAction={(action) => void act(action)} />
      {message ? <p className={message.error ? "error-text" : undefined} role={message.error ? "alert" : "status"}>{message.text}</p> : null}
      {run.session_id ? (
        <RunSession key={run.session_id} host={host} workspaceId={run.workspace_id} sessionId={run.session_id}
          summaryId={run.summary_item_id} revision={revision} />
      ) : null}
      {run.changeset_id ? (
        <button type="button" className="small" onClick={() => setChangeset(run.changeset_id)}>{strings.changeset}</button>
      ) : null}
      {run.checkpoint_id && run.session_id ? (
        <div>
          <h4>{strings.checkpoint}</h4>
          <CheckpointPanel key={run.checkpoint_id} workspaceId={run.workspace_id} sessionId={run.session_id}
            checkpointId={run.checkpoint_id} runActive={run.state === "running"} host={host} />
        </div>
      ) : null}
      <LeftoverWorktrees worktrees={run.leftover_worktrees} scheduleLabel={label} onReview={setChangeset} />
      {changeset ? (
        <ModalDialog title={strings.changeset} onClose={() => { setChangeset(undefined); query.reload(); }}
          className="ext-dialog manager-wide-dialog">
          <button type="button" onClick={() => { setChangeset(undefined); query.reload(); }}>{strings.close}</button>
          <Suspense fallback={<p role="status">{vi.common.loading}</p>}>
            <ReviewView key={changeset} host={host} changesetId={changeset} workspaceId={run.workspace_id} />
          </Suspense>
        </ModalDialog>
      ) : null}
    </div>
  );
}
