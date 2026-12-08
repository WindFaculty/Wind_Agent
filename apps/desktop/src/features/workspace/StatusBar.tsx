import { useEffect } from "react";
import type { TokenUsage } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { budgetWarnings } from "../models/budgets";
import { shortModelName } from "../chat/turnFormat";
import { useBudgetStore } from "../../state/budgetStore";
import { useCatalogStore } from "../../state/catalogStore";
import { useHostStore } from "../../state/hostStore";
import { activeHost } from "../../state/runtime";
import { latestUsage, useSessionStore } from "../../state/sessionStore";
import { useWorkspaceStore } from "../../state/workspaceStore";

export function contextUsagePercent(usage: TokenUsage | undefined, contextWindow: number | undefined): number | null {
  if (!usage || contextWindow === undefined || contextWindow <= 0) return null;
  const used = usage.input_tokens + usage.output_tokens + usage.reasoning_tokens;
  return Math.max(0, Math.round((used / contextWindow) * 100));
}

export function StatusBar({ workspaceId }: { workspaceId: string }) {
  const phase = useHostStore((state) => state.phase);
  const mode = useHostStore((state) => state.mode);
  const usageRevision = useHostStore((state) => state.usageRevision);
  const statuses = useBudgetStore((state) => state.statuses);
  const loadBudgets = useBudgetStore((state) => state.load);
  const locked = useWorkspaceStore((state) => state.workspaces[workspaceId]?.locked ?? false);
  const activeSession = useWorkspaceStore(
    (state) => state.activeSessionByWorkspace[workspaceId],
  );
  const session = useSessionStore((state) =>
    activeSession ? state.sessions[activeSession] : undefined,
  );
  const models = useCatalogStore((state) => state.models);
  const firstModel = models[0];

  useEffect(() => {
    if (phase !== "ready") return;
    try {
      void loadBudgets(activeHost());
    } catch {
      // Runtime host is not ready yet; the next update retries.
    }
  }, [phase, usageRevision, loadBudgets]);

  const hostLabel =
    phase === "ready"
      ? vi.status.hostReady
      : phase === "starting"
        ? vi.status.hostStarting
        : vi.status.hostDisconnected;
  const model = session?.modelRef ?? firstModel;
  const auto = model?.provider_id === "auto" && model?.model_id === "auto";
  const modelLabel = !model
    ? vi.status.noModel
    : auto
      ? vi.chat.modelAuto
      : shortModelName(model.model_id);
  const modelTitle = !model
    ? vi.status.noModel
    : auto
      ? vi.chat.modelAuto
      : vi.chat.callBadge(model.provider_id, model.model_id);
  const catalogEntry =
    model === undefined
      ? undefined
      : models.find(
          (entry) =>
            entry.provider_id === model.provider_id && entry.model_id === model.model_id,
        );
  const usagePercent = contextUsagePercent(latestUsage(session), catalogEntry?.context_window);
  const warnings = budgetWarnings(statuses);
  const exceeded = warnings.some((status) => status.state === "exceeded");

  return (
    <footer className="status-bar" data-testid="status-bar">
      <span className={`status-dot status-${phase}`} aria-hidden="true" />
      <span>
        {vi.status.host}: {hostLabel}
        {mode === "mock" ? ` (${vi.status.mockMode})` : ""}
      </span>
      <span>{vi.status.lock}: {locked ? vi.status.locked : vi.status.unlocked}</span>
      <span data-testid="status-model" title={modelTitle}>
        {vi.status.model}: {modelLabel}
      </span>
      <span title={vi.status.context}>
        {usagePercent === null
          ? vi.status.contextUnknown
          : vi.status.contextUsage(usagePercent)}
      </span>
      {warnings.length > 0 ? (
        <span
          className={`status-budget-warning${exceeded ? " is-danger" : ""}`}
          data-testid="budget-warning"
          data-state={exceeded ? "exceeded" : "warn"}
          title={vi.models.budgets.title}
        >
          {vi.status.budgetWarning(warnings.length)}
        </span>
      ) : null}
      {session?.compacting ? <span className="status-compacting">{vi.status.compacting}</span> : null}
    </footer>
  );
}
