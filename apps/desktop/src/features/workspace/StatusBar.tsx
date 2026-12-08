import type { TokenUsage } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useCatalogStore } from "../../state/catalogStore";
import { useHostStore } from "../../state/hostStore";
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
  const locked = useWorkspaceStore((state) => state.workspaces[workspaceId]?.locked ?? false);
  const activeSession = useWorkspaceStore(
    (state) => state.activeSessionByWorkspace[workspaceId],
  );
  const session = useSessionStore((state) =>
    activeSession ? state.sessions[activeSession] : undefined,
  );
  const models = useCatalogStore((state) => state.models);
  const firstModel = models[0];

  const hostLabel =
    phase === "ready"
      ? vi.status.hostReady
      : phase === "starting"
        ? vi.status.hostStarting
        : vi.status.hostDisconnected;
  const model = session?.modelRef ?? firstModel;
  const modelLabel = model ? vi.chat.callBadge(model.provider_id, model.model_id) : vi.status.noModel;
  const catalogEntry =
    model === undefined
      ? undefined
      : models.find(
          (entry) =>
            entry.provider_id === model.provider_id && entry.model_id === model.model_id,
        );
  const usagePercent = contextUsagePercent(latestUsage(session), catalogEntry?.context_window);

  return (
    <footer className="status-bar" data-testid="status-bar">
      <span className={`status-dot status-${phase}`} aria-hidden="true" />
      <span>
        {vi.status.host}: {hostLabel}
        {mode === "mock" ? ` (${vi.status.mockMode})` : ""}
      </span>
      <span>{vi.status.lock}: {locked ? vi.status.locked : vi.status.unlocked}</span>
      <span>{vi.status.model}: {modelLabel}</span>
      <span title={vi.status.context}>
        {usagePercent === null
          ? vi.status.contextUnknown
          : vi.status.contextUsage(usagePercent)}
      </span>
      {session?.compacting ? <span className="status-compacting">{vi.status.compacting}</span> : null}
    </footer>
  );
}
