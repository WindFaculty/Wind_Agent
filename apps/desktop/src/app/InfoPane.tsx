import { SlidersHorizontal, Sparkles } from "lucide-react";
import { vi } from "../i18n/vi";
import { useCatalogStore } from "../state/catalogStore";
import { latestUsage, safetyCounts, useSessionStore, type AppliedChangeSet } from "../state/sessionStore";
import { useUiStore, type InfoMode, type InfoTab } from "../state/uiStore";
import { useWorkspaceStore } from "../state/workspaceStore";
import { AssistantPanel } from "../features/assistant/AssistantPanel";
import { BrowserInfoTab } from "../features/browser/BrowserInfoTab";
import { VmPanel } from "../features/vm/VmPanel";
import { vmText } from "../features/vm/vmText";
import { SubagentCard } from "../features/chat/SubagentCard";
import { CheckpointPanel } from "../features/planning/CheckpointPanel";
import { pendingPlanCount, PlanPanel } from "../features/planning/PlanPanel";
import { reviewTurnTitle } from "../features/review/reviewGroups";
import { fileStatusLetter } from "../features/review/stateLabels";
import { contextUsagePercent } from "../features/workspace/StatusBar";
import { EmptyInfo } from "./Welcome";

const TABS: { key: InfoTab; label: string }[] = [
  { key: "changes", label: vi.info.tabs.changes },
  { key: "plan", label: vi.info.tabs.plan },
  { key: "subagents", label: vi.info.tabs.subagents },
  { key: "browser", label: vi.info.tabs.browser },
  { key: "context", label: vi.info.tabs.context },
  { key: "checkpoints", label: vi.checkpoints.tab },
  { key: "vm", label: vmText.tab },
];

function ChangesPanel({ sessionId, workspaceId }: { sessionId: string; workspaceId: string }) {
  const changesets = useSessionStore((state) =>
    state.sessions[sessionId]?.changesets,
  );
  const record = useSessionStore((state) =>
    state.sessions[sessionId],
  );
  const list = changesets ?? [];
  if (list.length === 0) return <p className="muted">{vi.info.noChanges}</p>;
  const byTurn = new Map<string, AppliedChangeSet[]>();
  for (const changeset of list) {
    const key = changeset.turnId ?? "";
    const entries = byTurn.get(key) ?? [];
    entries.push(changeset);
    byTurn.set(key, entries);
  }
  return (
    <div className="info-changes">
      {[...byTurn.entries()].map(([turnId, entries]) => (
        <section className="info-change-group" key={turnId || "outside"}>
          <h4 className="info-section-title">
            {turnId ? reviewTurnTitle(record, turnId, vi.info.noTurn) : vi.info.noTurn}
          </h4>
          {entries.map((changeset) => (
            <div className="info-change" key={changeset.changesetId}>
              <button
                type="button"
                className="info-change-header"
                onClick={() =>
                  useUiStore.getState().openReview({
                    workspaceId,
                    changesetId: changeset.changesetId,
                    ...(changeset.turnId === undefined ? {} : { turnId: changeset.turnId }),
                    sessionId,
                  })
                }
              >
                <span>{vi.info.reviewChangeset}</span>
                <span className="muted">
                  {vi.info.files(changeset.files.length)}
                </span>
              </button>
              <ul className="info-change-files">
                {changeset.files.map((file) => (
                  <li key={file.path}>
                    <span className={`file-status file-status-${file.status}`}>
                      {fileStatusLetter(file.status)}
                    </span>
                    <span className="file-path" title={file.path}>
                      {file.path}
                    </span>
                    <span className="muted">
                      +{Number(file.added)} / −{Number(file.removed)}
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </section>
      ))}
    </div>
  );
}

function SubagentsPanel({
  sessionId,
  workspaceId,
}: {
  sessionId: string;
  workspaceId: string;
}) {
  const items = useSessionStore((state) =>
    state.sessions[sessionId]?.items,
  );
  const modelRef = useSessionStore((state) =>
    state.sessions[sessionId]?.modelRef,
  );
  const subagents = Object.values(items ?? {})
    .filter((item) => item.kind === "subagent" && item.subagent)
    .sort((left, right) => left.seq - right.seq);
  if (subagents.length === 0) return <p className="muted">{vi.info.noSubagents}</p>;
  return (
    <div className="info-subagents">
      {subagents.map((item) =>
        item.subagent ? (
          <SubagentCard
            key={item.itemId}
            subagent={item.subagent}
            workspaceId={workspaceId}
            modelRef={modelRef}
          />
        ) : null,
      )}
    </div>
  );
}

function ContextPanel({ sessionId }: { sessionId?: string }) {
  const session = useSessionStore((state) =>
    sessionId ? state.sessions[sessionId] : undefined,
  );
  const models = useCatalogStore((state) => state.models);
  if (!sessionId || !session) return <p className="muted">{vi.info.noSession}</p>;
  const model = session.modelRef;
  const entry =
    model === undefined
      ? undefined
      : models.find(
          (candidate) =>
            candidate.provider_id === model.provider_id &&
            candidate.model_id === model.model_id,
        );
  const usage = latestUsage(session);
  const safety = safetyCounts(session);
  const percent = contextUsagePercent(usage, entry?.context_window);
  return (
    <div className="info-context">
      <dl className="info-context-grid">
        <dt>{vi.info.model}</dt>
        <dd>
          {model
            ? vi.chat.callBadge(model.provider_id, model.model_id)
            : vi.status.noModel}
        </dd>
        <dt>{vi.safety.verdicts}</dt>
        <dd data-testid="session-safety-counts">{vi.safety.allow} {safety.allow} · {vi.safety.block} {safety.block}</dd>
        <dt>{vi.info.contextMeter}</dt>
        <dd>
          {percent === null
            ? vi.info.contextUnknown
            : vi.info.contextPercent(percent)}
        </dd>
      </dl>
      <div
        className="context-meter"
        role="meter"
        aria-label={vi.info.contextMeter}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={percent ?? 0}
      >
        <span style={{ width: `${Math.min(100, percent ?? 0)}%` }} />
      </div>
      {usage ? (
        <dl className="info-context-grid">
          <dt>{vi.info.inputTokens}</dt>
          <dd>{Number(usage.input_tokens).toLocaleString("vi-VN")}</dd>
          <dt>{vi.info.outputTokens}</dt>
          <dd>{Number(usage.output_tokens).toLocaleString("vi-VN")}</dd>
          <dt>{vi.info.reasoningTokens}</dt>
          <dd>{Number(usage.reasoning_tokens).toLocaleString("vi-VN")}</dd>
          <dt>{vi.info.cacheTokens}</dt>
          <dd>{Number(usage.cache_tokens).toLocaleString("vi-VN")}</dd>
        </dl>
      ) : (
        <p className="muted">{vi.info.noUsage}</p>
      )}
    </div>
  );
}

export function InfoPane({
  workspaceId,
  modeOverride,
}: {
  workspaceId: string;
  modeOverride?: InfoMode;
}) {
  const storeMode = useUiStore((state) => state.infoMode ?? "assistant");
  const mode = modeOverride ?? storeMode;
  const tab = useUiStore((state) => state.infoTab);
  const sessionId = useWorkspaceStore(
    (state) => state.activeSessionByWorkspace[workspaceId],
  );
  const pendingPlans = useSessionStore((state) =>
    sessionId ? pendingPlanCount(state.sessions[sessionId]) : 0,
  );

  return (
    <aside className="info-pane" aria-label={vi.info.ariaLabel} data-testid="info-pane">
      <div className="info-mode-bar" role="tablist" aria-label={vi.info.modeAriaLabel}>
        <button
          type="button"
          role="tab"
          aria-selected={mode === "assistant"}
          className={`info-mode-btn${mode === "assistant" ? " is-active" : ""}`}
          data-testid="info-mode-assistant"
          onClick={() => useUiStore.getState().setInfoMode("assistant")}
        >
          <Sparkles size={13} aria-hidden="true" />
          <span>{vi.info.modes.assistant}</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={mode === "inspector"}
          className={`info-mode-btn${mode === "inspector" ? " is-active" : ""}`}
          data-testid="info-mode-inspector"
          onClick={() => useUiStore.getState().setInfoMode("inspector")}
        >
          <SlidersHorizontal size={13} aria-hidden="true" />
          <span>{vi.info.modes.inspector}</span>
          {pendingPlans ? <span className="badge" aria-hidden="true">{pendingPlans}</span> : null}
        </button>
      </div>

      {mode === "assistant" ? (
        <AssistantPanel workspaceId={workspaceId} sessionId={sessionId} />
      ) : (
        <>
          <div className="info-tabs" role="tablist" aria-label={vi.info.ariaLabel}>
            {TABS.map((entry) => (
              <button
                key={entry.key}
                type="button"
                role="tab"
                aria-selected={tab === entry.key}
                aria-label={entry.key === "plan" && pendingPlans
                  ? `${entry.label} · ${vi.planning.waiting(pendingPlans)}`
                  : entry.label}
                className={`info-tab${tab === entry.key ? " is-active" : ""}`}
                data-testid={`info-tab-${entry.key}`}
                onClick={() => useUiStore.getState().setInfoTab(entry.key)}
              >
                {entry.label}
                {entry.key === "plan" && pendingPlans ? <span className="badge" aria-hidden="true">{pendingPlans}</span> : null}
              </button>
            ))}
          </div>
          <div className="info-content">
            {!sessionId ? (
              <EmptyInfo key={workspaceId} workspaceId={workspaceId} />
            ) : tab === "changes" ? (
              <ChangesPanel workspaceId={workspaceId} sessionId={sessionId} />
            ) : tab === "plan" ? (
              <PlanPanel key={sessionId} workspaceId={workspaceId} sessionId={sessionId} />
            ) : tab === "subagents" ? (
              <SubagentsPanel workspaceId={workspaceId} sessionId={sessionId} />
            ) : tab === "browser" ? (
              <BrowserInfoTab sessionId={sessionId} />
            ) : tab === "checkpoints" ? (
              <CheckpointPanel key={sessionId} workspaceId={workspaceId} sessionId={sessionId} />
            ) : tab === "vm" ? (
              <VmPanel key={sessionId} sessionId={sessionId} />
            ) : (
              <ContextPanel sessionId={sessionId} />
            )}
          </div>
        </>
      )}
    </aside>
  );
}
