import { useEffect, useMemo, useRef, useState, type RefObject } from "react";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import type { AttentionConflict } from "../../state/attentionStore";
import { useAttentionStore } from "../../state/attentionStore";
import { useSettingsStore } from "../../state/settingsStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { OrchestrationRunDialog } from "../orchestration/OrchestrationRunDialog";
import { resolveRunWorkspace } from "../orchestration/orchestrationActions";
import { ApprovalItem } from "./ApprovalItem";
import {
  actionOutcome,
  attentionError,
  type ActionOutcome,
  type ApprovalSubmit,
  type GateSubmit,
  type QuestionSubmit,
} from "./attentionActions";
import {
  groupAttentionItems,
  type ApprovalAttentionItem,
  type AttentionGroups,
  type CoordinatorDecision,
  type GateAttentionItem,
  type QuestionAttentionItem,
  type SuggestionAttentionItem,
  type TriggerResultAttentionItem,
} from "./attentionModel";
import { CoordinatorApproveToggle, coordinatorCanApprove, withCoordinatorCanApprove } from "./CoordinatorApproveToggle";
import { CoordinatorDecisionRow } from "./CoordinatorDecisionRow";
import { GateItem } from "./GateItem";
import { QuestionItem } from "./QuestionItem";
import { StuckItem } from "./StuckItem";
import { SuggestionItem } from "./SuggestionItem";
import { TriggerResultItem } from "./TriggerResultItem";
import { WorkerDesktopToggle } from "./WorkerDesktopToggle";

export interface AttentionInboxProps {
  heading?: RefObject<HTMLHeadingElement | null>;
  groups: AttentionGroups;
  decisions: CoordinatorDecision[];
  suggestions?: SuggestionAttentionItem[];
  triggerResults?: TriggerResultAttentionItem[];
  triggerResultError?: string;
  conflicts: Record<string, AttentionConflict>;
  loaded: boolean;
  failed: boolean;
  coordinatorEnabled: boolean;
  savingToggle: boolean;
  toggleError?: string;
  toggleMessage?: string;
  onReload: () => void;
  onToggleApprove: (next: boolean) => void;
  onDismissConflict: (key: string) => void;
  onResolveGate: GateSubmit;
  onReplyQuestion: QuestionSubmit;
  onDecideApproval: ApprovalSubmit;
  onOpenRun: (runId: string) => void;
  onDismissSuggestion?: (item: SuggestionAttentionItem) => void;
  onDismissTriggerResult?: (item: TriggerResultAttentionItem) => void;
}

/** Presentational "Cần bạn" inbox (testable with static rendering). */
export function AttentionInbox({
  heading,
  groups,
  decisions,
  suggestions = [],
  triggerResults = [],
  triggerResultError,
  conflicts,
  loaded,
  failed,
  coordinatorEnabled,
  savingToggle,
  toggleError,
  toggleMessage,
  onReload,
  onToggleApprove,
  onDismissConflict,
  onResolveGate,
  onReplyQuestion,
  onDecideApproval,
  onOpenRun,
  onDismissSuggestion,
  onDismissTriggerResult,
}: AttentionInboxProps) {
  const strings = vi.attention;
  const count =
    groups.gate.length +
    groups.question.length +
    groups.approval.length +
    groups.stuck.length +
    suggestions.length +
    triggerResults.length;
  return (
    <section aria-label={strings.title} data-testid="attention-section">
      <div className="attention-head">
        <h3 ref={heading} tabIndex={-1}>
          {strings.title}{" "}
          {count > 0 ? (
            <span className="orch-badge orch-badge-accent" aria-label={strings.badge(count)}>
              {count}
            </span>
          ) : null}
        </h3>
        <button type="button" className="small" onClick={onReload}>
          {strings.reload}
        </button>
      </div>
      <CoordinatorApproveToggle
        checked={coordinatorEnabled}
        saving={savingToggle}
        error={toggleError}
        message={toggleMessage}
        onChange={onToggleApprove}
      />
      {Object.values(conflicts).map((conflict) => (
        <div key={conflict.key} className="attention-conflict" role="alert">
          <p className="error-text">{strings.conflictBanner(conflict.label)}</p>
          <button type="button" className="small" onClick={() => onDismissConflict(conflict.key)}>
            {strings.dismiss}
          </button>
        </div>
      ))}
      {triggerResultError ? (
        <p role="alert" className="error-text">{triggerResultError}</p>
      ) : null}
      {!loaded ? (
        failed ? (
          <p role="alert" className="error-text">
            {strings.loadFailed}
          </p>
        ) : (
          <p role="status">{strings.loading}</p>
        )
      ) : (
        <>
          {failed ? (
            <p role="alert" className="error-text">
              {strings.loadFailed}
            </p>
          ) : null}
          {count === 0 && decisions.length === 0 ? (
            <p className="muted">{strings.empty}</p>
          ) : null}
          {groups.gate.length > 0 ? (
            <div className="attention-group">
              <h4>{strings.groups.gate}</h4>
              {groups.gate.map((item) => (
                <GateItem key={item.key} item={item} onSubmit={onResolveGate} />
              ))}
            </div>
          ) : null}
          {groups.question.length > 0 ? (
            <div className="attention-group">
              <h4>{strings.groups.question}</h4>
              {groups.question.map((item) => (
                <QuestionItem key={item.key} item={item} onSubmit={onReplyQuestion} />
              ))}
            </div>
          ) : null}
          {groups.approval.length > 0 ? (
            <div className="attention-group">
              <h4>{strings.groups.approval}</h4>
              {groups.approval.map((item) => (
                <ApprovalItem
                  key={item.key}
                  item={item}
                  coordinatorEnabled={coordinatorEnabled}
                  onDecide={onDecideApproval}
                />
              ))}
            </div>
          ) : null}
          {groups.stuck.length > 0 ? (
            <div className="attention-group">
              <h4>{strings.groups.stuck}</h4>
              {groups.stuck.map((item) => (
                <StuckItem key={item.key} item={item} onOpenRun={onOpenRun} />
              ))}
            </div>
          ) : null}
          {triggerResults.length > 0 ? (
            <div className="attention-group" data-testid="attention-trigger-results">
              <h4>{strings.groups.triggerResults}</h4>
              <ul className="attention-items">
                {triggerResults.map((item) => (
                  <TriggerResultItem
                    key={item.key}
                    item={item}
                    onOpenRun={onOpenRun}
                    onDismiss={onDismissTriggerResult}
                  />
                ))}
              </ul>
            </div>
          ) : null}
          {suggestions.length > 0 ? (
            <div className="attention-group" data-testid="attention-suggestions">
              <h4>{strings.groups.suggestions}</h4>
              <ul className="attention-items">
                {suggestions.map((item) => (
                  <SuggestionItem
                    key={item.key}
                    item={item}
                    onDismiss={onDismissSuggestion}
                    onOpenRun={onOpenRun}
                  />
                ))}
              </ul>
            </div>
          ) : null}
          {decisions.length > 0 ? (
            <div className="attention-group">
              <h4>{strings.groups.decisions}</h4>
              <ul className="attention-decisions">
                {decisions.map((decision) => (
                  <CoordinatorDecisionRow
                    key={decision.key}
                    decision={decision}
                    onOpenRun={onOpenRun}
                  />
                ))}
              </ul>
            </div>
          ) : null}
        </>
      )}
    </section>
  );
}

/** Manager section: hidden unless `orchestration.enabled` is on. */
export function AttentionSection({
  host,
  heading,
}: {
  host: HostClient;
  heading?: RefObject<HTMLHeadingElement | null>;
}) {
  const enabled = useSettingsStore((state) => state.settings.orchestration?.enabled === true);
  const coordinatorEnabled = useSettingsStore((state) => coordinatorCanApprove(state.settings));
  const saving = useSettingsStore((state) => state.saving);
  const items = useAttentionStore((state) => state.items);
  const decisions = useAttentionStore((state) => state.decisions);
  const suggestions = useAttentionStore((state) => state.suggestions);
  const triggerResults = useAttentionStore((state) => state.triggerResults);
  const conflicts = useAttentionStore((state) => state.conflicts);
  const loaded = useAttentionStore((state) => state.loaded);
  const failed = useAttentionStore((state) => state.failed);
  const snapshots = useAttentionStore((state) => state.snapshots);
  const activeWorkspaceId = useWorkspaceStore((state) => state.activeWorkspaceId);
  const [toggleError, setToggleError] = useState<string>();
  const [toggleMessage, setToggleMessage] = useState<string>();
  const [triggerResultError, setTriggerResultError] = useState<string>();
  const [openRunId, setOpenRunId] = useState<string>();
  const opener = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (enabled) void useAttentionStore.getState().refresh(host);
    else useAttentionStore.getState().reset();
  }, [host, enabled]);

  useEffect(() => {
    if (openRunId === undefined && opener.current?.isConnected) {
      opener.current.focus();
      opener.current = null;
    }
  }, [openRunId]);

  const groups = useMemo(() => groupAttentionItems(items), [items]);

  if (!enabled) return null;

  async function reload() {
    setTriggerResultError(undefined);
    await useAttentionStore.getState().refresh(host);
  }

  async function toggleApprove(next: boolean) {
    setToggleError(undefined);
    setToggleMessage(undefined);
    try {
      await useSettingsStore
        .getState()
        .updateFresh(host, (current) => withCoordinatorCanApprove(current, next));
      setToggleMessage(vi.attention.toggle.saved);
    } catch {
      setToggleError(vi.attention.toggle.saveFailed);
    }
  }

  async function handleOutcome(
    key: string,
    label: string,
    error: unknown,
  ): Promise<ActionOutcome> {
    const mapping = attentionError(error);
    const store = useAttentionStore.getState();
    if (mapping.conflict) store.recordConflict(key, label, mapping.text);
    if (mapping.refresh) void store.refresh(host);
    return actionOutcome(error);
  }

  const onResolveGate: GateSubmit = async (
    item: GateAttentionItem,
    resolution: string,
    requestId: string,
  ) => {
    try {
      await useAttentionStore.getState().resolveGate(host, item.gate.id, resolution, requestId);
      return {};
    } catch (error) {
      return handleOutcome(
        item.key,
        vi.attention.gateLabel(item.gate.question),
        error,
      );
    }
  };

  const onReplyQuestion: QuestionSubmit = async (
    item: QuestionAttentionItem,
    body: string,
    requestId: string,
  ) => {
    try {
      await useAttentionStore.getState().replyQuestion(host, item.message.id, body, requestId);
      return {};
    } catch (error) {
      return handleOutcome(
        item.key,
        vi.attention.questionLabel(item.workerAgent ?? "worker", item.runObjective),
        error,
      );
    }
  };

  const onDecideApproval: ApprovalSubmit = async (
    item: ApprovalAttentionItem,
    decision,
    body,
    requestId,
  ) => {
    try {
      await useAttentionStore
        .getState()
        .decideApproval(host, item.message, decision, body, requestId);
      return {};
    } catch (error) {
      const category =
        vi.permissions.categories[item.category as keyof typeof vi.permissions.categories] ??
        item.category;
      return handleOutcome(
        item.key,
        vi.attention.approvalLabel(category, item.runObjective),
        error,
      );
    }
  };

  function openRun(runId: string) {
    opener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setOpenRunId(runId);
  }

  const snapshot = openRunId ? snapshots[openRunId] : undefined;
  const workspaceId = snapshot
    ? resolveRunWorkspace(snapshot.run, activeWorkspaceId)
    : (activeWorkspaceId ?? "");

  return (
    <>
      <WorkerDesktopToggle host={host} />
      <AttentionInbox
        heading={heading}
        groups={groups}
        decisions={decisions}
        suggestions={suggestions}
        triggerResults={triggerResults}
        triggerResultError={triggerResultError}
        conflicts={conflicts}
        loaded={loaded}
        failed={failed}
        coordinatorEnabled={coordinatorEnabled}
        savingToggle={saving}
        toggleError={toggleError}
        toggleMessage={toggleMessage}
        onReload={() => void reload()}
        onToggleApprove={(next) => void toggleApprove(next)}
        onDismissConflict={(key) => useAttentionStore.getState().dismissConflict(key)}
        onResolveGate={onResolveGate}
        onReplyQuestion={onReplyQuestion}
        onDecideApproval={onDecideApproval}
        onOpenRun={openRun}
        onDismissSuggestion={(item) => {
          void useAttentionStore
            .getState()
            .dismissSuggestion(host, item)
            .catch(() => {
              useAttentionStore
                .getState()
                .recordConflict(item.key, item.title, vi.attention.actionFailed);
            });
        }}
        onDismissTriggerResult={(item) => {
          setTriggerResultError(undefined);
          void useAttentionStore
            .getState()
            .dismissTriggerResult(host, item)
            .catch(() => setTriggerResultError(vi.attention.triggerResult.dismissFailed));
        }}
      />
      {openRunId ? (
        <OrchestrationRunDialog
          host={host}
          runId={openRunId}
          workspaceId={workspaceId}
          onClose={() => setOpenRunId(undefined)}
        />
      ) : null}
    </>
  );
}
