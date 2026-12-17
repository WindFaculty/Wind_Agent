import { useEffect, type ReactNode } from "react";
import type { LspServerState, LspStatusNotification, McpServerState, TokenUsage } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { budgetWarnings } from "../models/budgets";
import { shortModelName } from "../chat/turnFormat";
import { LspInstallDialog, LspInstallDialogView } from "../extensions/LspInstallDialog";
import {
  latestLspForWorkspace,
  lspStatusLabel,
  pendingMissingLsp,
} from "../extensions/lspActions";
import { mcpSummaryStatus } from "../extensions/mcpActions";
import { useBudgetStore } from "../../state/budgetStore";
import { useCatalogStore } from "../../state/catalogStore";
import { useHostStore, type HostPhase } from "../../state/hostStore";
import { activeHost } from "../../state/runtime";
import { latestUsage, useSessionStore } from "../../state/sessionStore";
import { useUiStore, type SettingsSection } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";

export function contextUsagePercent(usage: TokenUsage | undefined, contextWindow: number | undefined): number | null {
  if (!usage || contextWindow === undefined || contextWindow <= 0) return null;
  const used = usage.input_tokens + usage.output_tokens + usage.reasoning_tokens;
  return Math.max(0, Math.round((used / contextWindow) * 100));
}

function mcpDotClass(state: McpServerState): string {
  if (state === "ready") return "status-ready";
  if (state === "failed") return "status-disconnected";
  if (state === "starting" || state === "needs_auth") return "status-starting";
  return "";
}

function lspDotClass(state: LspServerState, installing: boolean): string {
  if (installing || state === "starting") return "status-starting";
  if (state === "ready") return "status-ready";
  if (state === "failed" || state === "missing") return "status-disconnected";
  return "";
}

export function StatusBarView({
  workspaceId,
  phase,
  mode,
  locked,
  modelLabel,
  modelTitle,
  usagePercent,
  warningCount,
  exceeded,
  compacting,
  mcpSummary,
  activeLsp,
  lspIsInstalling,
  pendingLsp,
  onOpenSettingsSection,
  onDismissLsp,
  renderDialog,
}: {
  workspaceId: string;
  phase: HostPhase;
  mode?: "tauri" | "mock";
  locked: boolean;
  modelLabel: string;
  modelTitle: string;
  usagePercent: number | null;
  warningCount: number;
  exceeded: boolean;
  compacting: boolean;
  mcpSummary: { state: McpServerState; label: string } | null;
  activeLsp?: LspStatusNotification;
  lspIsInstalling: boolean;
  pendingLsp?: LspStatusNotification;
  onOpenSettingsSection: (section: SettingsSection) => void;
  onDismissLsp: (workspaceId: string, language: LspStatusNotification["language"]) => void;
  renderDialog?: (pending: LspStatusNotification) => ReactNode;
}) {
  const hostLabel =
    phase === "ready"
      ? vi.status.hostReady
      : phase === "starting"
        ? vi.status.hostStarting
        : vi.status.hostDisconnected;
  const lspLabel = activeLsp
    ? lspStatusLabel(activeLsp.language, activeLsp.state, lspIsInstalling)
    : null;

  return (
    <footer className="status-bar" data-testid="status-bar">
      <span className="status-item">
        <span className={`status-dot status-${phase}`} aria-hidden="true" />
        {vi.status.host}: {hostLabel}
        {mode === "mock" ? ` (${vi.status.mockMode})` : ""}
      </span>
      <span className="status-item">
        <span className={`status-dot ${locked ? "status-starting" : "status-ready"}`} aria-hidden="true" />
        {vi.status.lock}: {locked ? vi.status.locked : vi.status.unlocked}
      </span>
      <span className="status-model" data-testid="status-model" title={modelTitle}>
        {vi.status.model}: {modelLabel}
      </span>
      <span title={vi.status.context}>
        {usagePercent === null
          ? vi.status.contextUnknown
          : vi.status.contextUsage(usagePercent)}
      </span>
      {mcpSummary ? (
        <button
          type="button"
          className="ghost small status-item-button"
          data-testid="status-mcp"
          data-state={mcpSummary.state}
          aria-label={mcpSummary.label}
          onClick={() => onOpenSettingsSection("mcp")}
        >
          <span className={`status-dot ${mcpDotClass(mcpSummary.state)}`} aria-hidden="true" />
          <span>{mcpSummary.label}</span>
        </button>
      ) : null}
      {activeLsp && lspLabel ? (
        <button
          type="button"
          className="ghost small status-item-button"
          data-testid="status-lsp"
          data-state={lspIsInstalling ? "installing" : activeLsp.state}
          aria-label={lspLabel}
          onClick={() => onOpenSettingsSection("lsp")}
        >
          <span
            className={`status-dot ${lspDotClass(activeLsp.state, lspIsInstalling)}`}
            aria-hidden="true"
          />
          <span>{lspLabel}</span>
        </button>
      ) : null}
      {warningCount > 0 ? (
        <span
          className={`status-budget-warning${exceeded ? " is-danger" : ""}`}
          data-testid="budget-warning"
          data-state={exceeded ? "exceeded" : "warn"}
          title={vi.models.budgets.title}
        >
          {vi.status.budgetWarning(warningCount)}
        </span>
      ) : null}
      {compacting ? <span className="status-compacting">{vi.status.compacting}</span> : null}
      {pendingLsp
        ? renderDialog
          ? renderDialog(pendingLsp)
          : (
            <LspInstallDialogView
              language={pendingLsp.language}
              installing={false}
              onInstall={() => {}}
              onClose={() => onDismissLsp(workspaceId, pendingLsp.language)}
            />
          )
        : null}
    </footer>
  );
}

export function StatusBar({ workspaceId }: { workspaceId: string }) {
  const phase = useHostStore((state) => state.phase);
  const mode = useHostStore((state) => state.mode);
  const usageRevision = useHostStore((state) => state.usageRevision);
  const mcpServers = useHostStore((state) => state.mcpServers);
  const mcpStatuses = useHostStore((state) => state.mcpStatuses);
  const lspStatuses = useHostStore((state) => state.lspStatuses);
  const lastLspByWorkspace = useHostStore((state) => state.lastLspByWorkspace);
  const lspInstalling = useHostStore((state) => state.lspInstalling);
  const lspDismissed = useHostStore((state) => state.lspDismissed);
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
  const mcpSummary = mcpSummaryStatus(mcpServers, mcpStatuses);
  const activeLsp = latestLspForWorkspace(lspStatuses, lastLspByWorkspace, workspaceId);
  const lspIsInstalling = activeLsp ? (lspInstalling[activeLsp.language] ?? false) : false;
  const pendingLsp = pendingMissingLsp(lspStatuses, lspDismissed, workspaceId);

  return (
    <StatusBarView
      workspaceId={workspaceId}
      phase={phase}
      mode={mode}
      locked={locked}
      modelLabel={modelLabel}
      modelTitle={modelTitle}
      usagePercent={usagePercent}
      warningCount={warnings.length}
      exceeded={exceeded}
      compacting={Boolean(session?.compacting)}
      mcpSummary={mcpSummary}
      activeLsp={activeLsp}
      lspIsInstalling={lspIsInstalling}
      pendingLsp={pendingLsp}
      onOpenSettingsSection={(section) => useUiStore.getState().openSettingsSection(section)}
      onDismissLsp={(wsId, lang) => useHostStore.getState().dismissLspPrompt(wsId, lang)}
      renderDialog={(pending) => (
        <LspInstallDialog
          workspaceId={workspaceId}
          language={pending.language}
          onClose={() => useHostStore.getState().dismissLspPrompt(workspaceId, pending.language)}
        />
      )}
    />
  );
}
